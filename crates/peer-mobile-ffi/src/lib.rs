#![forbid(unsafe_code)]

//! Native binding with typed snapshots and transport/secure-hardware callbacks.
mod d3;
mod logical;
pub use logical::*;
mod view;

use peer_client_core as core;
use std::{
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;
use zeroize::Zeroizing;

pub use d3::*;
pub use view::*;

uniffi::setup_scaffolding!();

type Result<T> = std::result::Result<T, MobileError>;

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum MobileError {
    #[error("invalid input")]
    Invalid,
    #[error("authentication failed")]
    Authentication,
    #[error("credential expired")]
    Expired,
    #[error("pairing offer already consumed or unavailable")]
    PairingUnavailable,
    #[error("device authorization revoked")]
    Revoked,
    #[error("no authenticated connection")]
    Offline,
    #[error("operation conflicts with current state")]
    Conflict,
    #[error("sync gap, expected event {expected}")]
    SyncGap { expected: u64 },
    #[error("database unavailable")]
    Storage,
    #[error("secure random number generation failed")]
    Random,
}

impl From<core::Error> for MobileError {
    fn from(error: core::Error) -> Self {
        match error {
            core::Error::Invalid => Self::Invalid,
            core::Error::Authentication => Self::Authentication,
            core::Error::Expired => Self::Expired,
            core::Error::PairingUnavailable => Self::PairingUnavailable,
            core::Error::Revoked => Self::Revoked,
            core::Error::Offline => Self::Offline,
            core::Error::Conflict | core::Error::Rejected(_) => Self::Conflict,
            core::Error::SyncGap { expected } => Self::SyncGap { expected },
            core::Error::Storage(_) => Self::Storage,
            core::Error::Random => Self::Random,
        }
    }
}

fn now() -> Result<u64> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| MobileError::Invalid)?;
    elapsed
        .as_millis()
        .try_into()
        .map_err(|_| MobileError::Invalid)
}

fn id(value: &str) -> Result<Uuid> {
    Uuid::parse_str(value).map_err(|_| MobileError::Invalid)
}

#[derive(uniffi::Enum)]
pub enum Endpoint {
    LanMdns { service: String },
    DirectTls { uri: String },
    Relay { uri: String },
}

impl From<core::HostEndpoint> for Endpoint {
    fn from(endpoint: core::HostEndpoint) -> Self {
        match endpoint {
            core::HostEndpoint::LanMdns { service } => Self::LanMdns { service },
            core::HostEndpoint::DirectTls { uri } => Self::DirectTls { uri },
            core::HostEndpoint::Relay { uri } => Self::Relay { uri },
        }
    }
}

#[derive(uniffi::Enum)]
pub enum HardwarePublicKey {
    P256 { uncompressed_sec1: Vec<u8> },
    Ed25519 { bytes: Vec<u8> },
}

impl TryFrom<HardwarePublicKey> for core::HardwarePublicKey {
    type Error = core::Error;
    fn try_from(key: HardwarePublicKey) -> core::Result<Self> {
        match key {
            HardwarePublicKey::P256 { uncompressed_sec1 } => Ok(Self::P256(uncompressed_sec1)),
            HardwarePublicKey::Ed25519 { bytes } => Ok(Self::Ed25519(
                bytes.try_into().map_err(|_| core::Error::Authentication)?,
            )),
        }
    }
}

#[uniffi::export(callback_interface)]
#[async_trait::async_trait]
pub trait ForeignHardwareKeyStore: Send + Sync {
    fn public_key(&self) -> Result<HardwarePublicKey>;
    fn sign(&self, challenge: Vec<u8>) -> Result<Vec<u8>>;
    fn biometric_public_key(&self) -> Result<Option<HardwarePublicKey>>;
    async fn sign_with_biometrics(&self, challenge: Vec<u8>) -> Result<Vec<u8>>;
}

struct Hardware(Arc<dyn ForeignHardwareKeyStore>);

impl core::HardwareKeyStore for Hardware {
    fn public_key(&self) -> core::Result<core::HardwarePublicKey> {
        self.0
            .public_key()
            .map_err(|_| core::Error::Authentication)?
            .try_into()
    }

    fn sign(&self, challenge: &[u8]) -> core::Result<Vec<u8>> {
        self.0
            .sign(challenge.to_vec())
            .map_err(|_| core::Error::Authentication)
    }

    fn biometric_public_key(&self) -> core::Result<Option<core::HardwarePublicKey>> {
        self.0
            .biometric_public_key()
            .map_err(|_| core::Error::Authentication)?
            .map(TryInto::try_into)
            .transpose()
    }

    fn sign_with_biometrics<'a>(
        &'a self,
        challenge: &'a [u8],
    ) -> core::TransportFuture<'a, Vec<u8>> {
        Box::pin(async {
            self.0
                .sign_with_biometrics(challenge.to_vec())
                .await
                .map_err(|_| core::Error::Authentication)
        })
    }
}

#[derive(uniffi::Object)]
pub struct RelayRoutingAccess {
    value: core::RelayAccess,
}

#[uniffi::export]
impl RelayRoutingAccess {
    pub fn route_id(&self) -> String {
        self.value.route_id().into()
    }
    pub fn export_token(&self) -> Vec<u8> {
        self.value.export_token().to_vec()
    }
}

#[uniffi::export(callback_interface)]
#[async_trait::async_trait]
pub trait ForeignHostConnector: Send + Sync {
    /// Returns a connector-owned socket ID. Cancelled dials must release partial sockets.
    async fn dial(
        &self,
        host_id: String,
        endpoint: Endpoint,
        relay: Option<Arc<RelayRoutingAccess>>,
    ) -> Result<u64>;
    async fn send(&self, socket_id: u64, frame: Vec<u8>) -> Result<()>;
    async fn receive(&self, socket_id: u64) -> Result<Vec<u8>>;
    /// Close promptly and release any pending native reads or writes.
    fn close(&self, socket_id: u64);
}

struct Connector(Arc<dyn ForeignHostConnector>);

struct Wire {
    connector: Arc<dyn ForeignHostConnector>,
    socket_id: u64,
}

impl core::HostConnector for Connector {
    fn dial<'a>(
        &'a self,
        host_id: &'a str,
        endpoint: &'a core::HostEndpoint,
        relay: Option<&'a core::RelayAccess>,
    ) -> core::TransportFuture<'a, Box<dyn core::FrameTransport>> {
        Box::pin(async move {
            let relay = relay
                .cloned()
                .map(|value| Arc::new(RelayRoutingAccess { value }));
            let socket_id = self
                .0
                .dial(host_id.into(), endpoint.clone().into(), relay)
                .await
                .map_err(|_| core::Error::Offline)?;
            Ok(Box::new(Wire {
                connector: self.0.clone(),
                socket_id,
            }) as Box<dyn core::FrameTransport>)
        })
    }
}

impl core::FrameTransport for Wire {
    fn send(&mut self, frame: Vec<u8>) -> core::TransportFuture<'_, ()> {
        Box::pin(async {
            self.connector
                .send(self.socket_id, frame)
                .await
                .map_err(|_| core::Error::Offline)
        })
    }

    fn receive(&mut self) -> core::TransportFuture<'_, Vec<u8>> {
        Box::pin(async {
            self.connector
                .receive(self.socket_id)
                .await
                .map_err(|_| core::Error::Offline)
        })
    }
}

impl Drop for Wire {
    fn drop(&mut self) {
        self.connector.close(self.socket_id);
    }
}

#[derive(uniffi::Object)]
pub struct PairingOffer {
    offer: core::PairingPayload,
}

#[uniffi::export]
impl PairingOffer {
    pub fn host_id(&self) -> String {
        self.offer.host_id.clone()
    }
    pub fn host_ed25519_public_key(&self) -> Vec<u8> {
        self.offer.host_ed25519_pub_key.to_vec()
    }
    pub fn host_display_name(&self) -> String {
        self.offer.host_display_name.clone()
    }
    pub fn relay_access(&self) -> Result<Arc<RelayRoutingAccess>> {
        Ok(Arc::new(RelayRoutingAccess {
            value: self.offer.relay_access()?,
        }))
    }
    pub fn pairing_id(&self) -> String {
        self.offer.pairing_id.to_string()
    }
    pub fn candidate_endpoints(&self) -> Vec<Endpoint> {
        self.offer
            .candidate_endpoints
            .iter()
            .cloned()
            .map(Into::into)
            .collect()
    }
    pub fn expires_at_ms(&self) -> u64 {
        self.offer.expires_at_ms
    }
}

#[uniffi::export]
pub fn parse_pairing_uri(uri: String) -> Result<Arc<PairingOffer>> {
    let uri = Zeroizing::new(uri);
    Ok(Arc::new(PairingOffer {
        offer: core::PairingPayload::parse_uri(&uri, now()?)?,
    }))
}

#[derive(uniffi::Object)]
pub struct PairingExchange {
    hello: core::HandshakeRequest,
    state: Mutex<ExchangeState>,
    hardware: Hardware,
}

enum ExchangeState {
    Started(Box<core::ClientHandshake>),
    Confirming(core::ClientConfirmation),
    AwaitingGrant(core::ClientAwaitingGrant),
    Finished,
}

impl PairingExchange {
    /// Remove the old exchange before processing a frame. Errors invalidate that exchange.
    fn transition<T>(
        &self,
        step: impl FnOnce(ExchangeState) -> Result<(ExchangeState, T)>,
    ) -> Result<T> {
        let mut state = self.state.lock().map_err(|_| MobileError::Offline)?;
        let old = std::mem::replace(&mut *state, ExchangeState::Finished);
        let (next, result) = step(old)?;
        *state = next;
        Ok(result)
    }
}

#[uniffi::export]
impl PairingExchange {
    pub fn hello_frame(&self, use_relay: bool) -> Result<Vec<u8>> {
        if use_relay {
            Ok(self.hello.frame.clone())
        } else {
            Ok(self.hello.to_frame()?)
        }
    }

    pub fn receive_host_hello(&self, frame: Vec<u8>) -> Result<String> {
        self.transition(|state| {
            let ExchangeState::Started(handshake) = state else {
                return Err(MobileError::Conflict);
            };
            let confirmation = handshake.receive(&frame)?;
            let fingerprint = confirmation.fingerprint();
            Ok((ExchangeState::Confirming(confirmation), fingerprint))
        })
    }

    pub fn confirm_fingerprint(&self, fingerprint: String) -> Result<Vec<u8>> {
        self.transition(|state| {
            let ExchangeState::Confirming(confirmation) = state else {
                return Err(MobileError::Conflict);
            };
            let (waiting, proof) = confirmation.prove(&self.hardware, Some(&fingerprint))?;
            Ok((ExchangeState::AwaitingGrant(waiting), proof))
        })
    }

    pub fn finish(&self, receipt: Vec<u8>) -> Result<Arc<MobileGrant>> {
        self.transition(|state| {
            let ExchangeState::AwaitingGrant(waiting) = state else {
                return Err(MobileError::Conflict);
            };
            let (grant, _) = waiting.finish(&receipt)?;
            Ok((ExchangeState::Finished, Arc::new(MobileGrant { grant })))
        })
    }
}

#[derive(uniffi::Object)]
pub struct MobileGrant {
    grant: core::DeviceGrant,
}

#[uniffi::export]
impl MobileGrant {
    pub fn host_id(&self) -> String {
        self.grant.host_id().into()
    }
    pub fn device_id(&self) -> String {
        self.grant.device_id().into()
    }

    /// Write these bytes to platform-protected credential storage.
    pub fn export_credential(&self) -> Result<Vec<u8>> {
        Ok(self.grant.export_credential()?.to_vec())
    }

    /// Provision the independently protected notification extension.
    pub fn export_push_key(&self) -> Vec<u8> {
        self.grant.push_key().to_vec()
    }
}

#[uniffi::export]
pub fn import_device_grant(credential: Vec<u8>) -> Result<Arc<MobileGrant>> {
    let credential = Zeroizing::new(credential);
    Ok(Arc::new(MobileGrant {
        grant: core::DeviceGrant::import_credential(&credential)?,
    }))
}

#[derive(uniffi::Object)]
pub struct MobileCoreHandle {
    mirror: Arc<core::OfflineMirror>,
    pool: core::HostConnectionPool,
    hardware: Hardware,
}

#[uniffi::export(async_runtime = "tokio")]
impl MobileCoreHandle {
    #[uniffi::constructor]
    pub fn open(
        database_path: String,
        key_store: Box<dyn ForeignHardwareKeyStore>,
    ) -> Result<Arc<Self>> {
        let mirror = Arc::new(core::OfflineMirror::open(database_path)?);
        Ok(Arc::new(Self {
            pool: core::HostConnectionPool::new(mirror.clone()),
            mirror,
            hardware: Hardware(key_store.into()),
        }))
    }

    pub fn begin_pairing(
        &self,
        offer: Arc<PairingOffer>,
        device_id: String,
    ) -> Result<Arc<PairingExchange>> {
        let (handshake, hello) =
            core::ClientHandshake::pair(offer.offer.clone(), device_id, now()?)?;
        Ok(Arc::new(PairingExchange {
            hello,
            state: Mutex::new(ExchangeState::Started(Box::new(handshake))),
            hardware: Hardware(self.hardware.0.clone()),
        }))
    }

    pub async fn register_grant(&self, grant: Arc<MobileGrant>) -> Result<()> {
        Ok(self.pool.register(grant.grant.clone()).await?)
    }

    pub async fn forget_grant(&self, host_id: String) -> Result<()> {
        Ok(self.pool.forget(&host_id).await?)
    }

    pub async fn refresh_connection(
        &self,
        host_id: String,
        connector: Box<dyn ForeignHostConnector>,
    ) -> Result<Endpoint> {
        Ok(self
            .pool
            .refresh(
                &host_id,
                &self.hardware,
                &Connector(connector.into()),
                now()?,
            )
            .await?
            .into())
    }

    pub async fn sync(&self, host_id: String) -> Result<HostSync> {
        Ok(self.pool.sync(&host_id, now()?).await?.into())
    }

    pub fn snapshot(&self, host_id: Option<String>) -> Result<MobileSnapshot> {
        self.mirror.snapshot(host_id.as_deref())?.try_into()
    }

    /// Supply the last observed revision to suspend until a newer snapshot is available.
    pub async fn watch_snapshot(
        &self,
        host_id: Option<String>,
        after_revision: Option<u64>,
    ) -> Result<SnapshotUpdate> {
        let mut changes = self.mirror.subscribe();
        let mut revision = *changes.borrow_and_update();
        while Some(revision) == after_revision {
            changes.changed().await.map_err(|_| MobileError::Offline)?;
            revision = *changes.borrow_and_update();
        }
        Ok(SnapshotUpdate {
            revision,
            snapshot: self.snapshot(host_id)?,
        })
    }

    pub fn ledger(&self, host_id: Option<String>) -> Result<LedgerSnapshot> {
        self.mirror
            .snapshot(host_id.as_deref())?
            .hosts_engines
            .aggregate
            .try_into()
    }

    pub fn enqueue_message(
        &self,
        host_id: String,
        target_id: String,
        input: MessageInput,
        client_mutation_id: Option<String>,
    ) -> Result<QueuedMessage> {
        let key = client_mutation_id
            .as_deref()
            .map(id)
            .transpose()?
            .unwrap_or_else(Uuid::new_v4);
        Ok(queued_message(
            host_id.clone(),
            self.mirror
                .enqueue(&host_id, key, &target_id, input.into())?,
        ))
    }

    pub fn withdraw_mutation(&self, host_id: String, client_mutation_id: String) -> Result<()> {
        Ok(self
            .mirror
            .withdraw_pending_mutation(&host_id, id(&client_mutation_id)?)?)
    }

    pub async fn flush_pending_messages(&self, host_id: String) -> Result<()> {
        Ok(self.pool.flush_pending(&host_id).await?)
    }

    pub async fn reconcile_message(
        &self,
        host_id: String,
        client_mutation_id: String,
        dispatch_id: String,
    ) -> Result<QueuedMessage> {
        let entry = self
            .pool
            .reconcile(&host_id, id(&client_mutation_id)?, id(&dispatch_id)?)
            .await?;
        Ok(queued_message(host_id, entry))
    }

    pub async fn attest_approval(
        &self,
        host_id: String,
        ticket_id: String,
    ) -> Result<BiometricAttestation> {
        Ok(self
            .pool
            .biometric_attestation(&host_id, &ticket_id, &self.hardware, now()?)
            .await?
            .into())
    }

    pub async fn submit_approval(
        &self,
        host_id: String,
        submission: ApprovalSubmission,
    ) -> Result<ApprovalReceipt> {
        Ok(self
            .pool
            .submit_approval(&host_id, submission.try_into()?, now()?)
            .await?
            .into())
    }

    pub async fn request_remote_stop(
        &self,
        host_id: String,
        request_id: String,
        run_id: String,
        attempt_id: String,
    ) -> Result<StopReceipt> {
        Ok(self
            .pool
            .request_remote_stop(
                &host_id,
                core::StopTarget {
                    request_id: id(&request_id)?,
                    run_id,
                    attempt_id,
                },
            )
            .await?
            .into())
    }
}

#[uniffi::export]
pub fn decrypt_push_envelope_ffi(key: Vec<u8>, envelope: Vec<u8>) -> Result<PushSummary> {
    let key = Zeroizing::new(key);
    let key = key
        .as_slice()
        .try_into()
        .map_err(|_| MobileError::Invalid)?;
    Ok(core::decrypt_push_envelope(key, &envelope)?.into())
}

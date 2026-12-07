use crate::{
    Error, HardwareKeyStore, HardwarePublicKey, HostIdentity, Result, random_key, valid_id,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::Signer;
use hkdf::Hkdf;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use snow::{Builder, HandshakeState, TransportState};
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex},
};
use subtle::ConstantTimeEq;
use tokio::sync::watch;
use url::Url;
use uuid::Uuid;
use zeroize::{ZeroizeOnDrop, Zeroizing};

pub const PAIRING_TTL_MS: u64 = 300_000;
pub const LAN_SERVICE: &str = "_peer-daemon._tcp.local.";
const PATTERN: &str = "Noise_IKpsk2_25519_ChaChaPoly_SHA256";
const MAX_HANDSHAKE_FRAME: usize = 2048;
const MAX_URI_BYTES: usize = 8192;
const PAIRING_ROUTE_PREFIX: &str = "pair.";
const REVOKED_PREFIX: &[u8] = b"peer.reconnect-revoked.v1\0";
pub const MAX_NOISE_PLAINTEXT: usize = 3072;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, ZeroizeOnDrop)]
struct Secret(#[serde(with = "key_encoding")] [u8; 32]);

mod key_encoding {
    use super::*;

    pub fn serialize<S: serde::Serializer>(
        key: &[u8; 32],
        s: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&URL_SAFE_NO_PAD.encode(key))
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        d: D,
    ) -> std::result::Result<[u8; 32], D::Error> {
        let text = Zeroizing::new(String::deserialize(d)?);
        let mut key = [0; 32];
        if URL_SAFE_NO_PAD.decode_slice(&*text, &mut key).ok() != Some(32) {
            return Err(serde::de::Error::custom("invalid 32-byte key"));
        }
        Ok(key)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum HostEndpoint {
    LanMdns { service: String },
    DirectTls { uri: String },
    Relay { uri: String },
}

impl HostEndpoint {
    pub fn validate(&self) -> bool {
        match self {
            Self::LanMdns { service } => service == LAN_SERVICE,
            Self::DirectTls { uri } | Self::Relay { uri } => {
                let Ok(url) = Url::parse(uri) else {
                    return false;
                };
                let scheme = if matches!(self, Self::DirectTls { .. }) {
                    "https"
                } else {
                    "wss"
                };
                uri.len() <= 512
                    && url.scheme() == scheme
                    && url.has_host()
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.query().is_none()
                    && url.fragment().is_none()
            }
        }
    }
}

/// A bearer credential for the relay's outer route only. It cannot authenticate to the host.
#[derive(Clone)]
pub struct RelayAccess {
    route_id: String,
    token: Secret,
}

impl RelayAccess {
    pub fn route_id(&self) -> &str {
        &self.route_id
    }
    pub fn export_token(&self) -> Zeroizing<[u8; 32]> {
        Zeroizing::new(self.token.0)
    }

    fn derive(route_id: String, secret: &Secret, context: &[u8]) -> Result<Self> {
        let mut token = Secret([0; 32]);
        Hkdf::<Sha256>::new(Some(b"peer.relay-routing.v1"), &secret.0)
            .expand(context, &mut token.0)
            .map_err(auth)?;
        Ok(Self { route_id, token })
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PairingPayload {
    pub host_id: String,
    pub host_display_name: String,
    #[serde(with = "key_encoding")]
    pub host_ed25519_pub_key: [u8; 32],
    #[serde(with = "key_encoding")]
    host_noise_public_key: [u8; 32],
    one_time_pairing_secret: Secret,
    pub pairing_id: Uuid,
    pub candidate_endpoints: Vec<HostEndpoint>,
    pub issued_at_ms: u64,
    pub expires_at_ms: u64,
    host_signature: Vec<u8>,
}

impl std::fmt::Debug for PairingPayload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairingPayload")
            .field("host_id", &self.host_id)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Display for PairingPayload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(self, f)
    }
}

impl PairingPayload {
    pub fn relay_access(&self) -> Result<RelayAccess> {
        RelayAccess::derive(
            format!("{PAIRING_ROUTE_PREFIX}{}", self.pairing_id),
            &self.one_time_pairing_secret,
            b"pairing",
        )
    }

    pub fn to_uri(&self) -> Result<Zeroizing<String>> {
        let json = Zeroizing::new(encode(self)?);
        let uri = Zeroizing::new(format!("peer://pair/{}", URL_SAFE_NO_PAD.encode(&*json)));
        if uri.len() > MAX_URI_BYTES {
            return Err(Error::Invalid);
        }
        Ok(uri)
    }

    pub fn parse_uri(uri: &str, now_ms: u64) -> Result<Self> {
        if uri.len() > MAX_URI_BYTES {
            return Err(Error::Invalid);
        }
        let raw = Zeroizing::new(
            URL_SAFE_NO_PAD
                .decode(uri.strip_prefix("peer://pair/").ok_or(Error::Invalid)?)
                .map_err(|_| Error::Invalid)?,
        );
        let offer: Self = decode(&raw)?;
        offer.validate(now_ms)?;
        Ok(offer)
    }

    fn signing_bytes(&self) -> Result<Vec<u8>> {
        encode(&(
            "peer.pairing-offer.v1",
            &self.host_id,
            &self.host_display_name,
            self.host_ed25519_pub_key,
            self.host_noise_public_key,
            self.pairing_id,
            &self.candidate_endpoints,
            self.issued_at_ms,
            self.expires_at_ms,
            Sha256::digest(self.one_time_pairing_secret.0).as_slice(),
        ))
    }

    fn validate(&self, now_ms: u64) -> Result<()> {
        if now_ms >= self.expires_at_ms {
            return Err(Error::Expired);
        }
        if self.issued_at_ms > now_ms
            || self.expires_at_ms.checked_sub(self.issued_at_ms) != Some(PAIRING_TTL_MS)
            || !valid_id(&self.host_id)
            || self.host_display_name.trim().is_empty()
            || self.host_display_name.len() > 128
            || !valid_endpoints(&self.candidate_endpoints)
        {
            return Err(Error::Invalid);
        }
        crate::identity::verify_ed25519(
            &self.host_ed25519_pub_key,
            &self.signing_bytes()?,
            &self.host_signature,
        )
    }
}

fn valid_device_id(device_id: &str) -> bool {
    valid_id(device_id) && !device_id.starts_with(PAIRING_ROUTE_PREFIX)
}

fn valid_endpoints(endpoints: &[HostEndpoint]) -> bool {
    !endpoints.is_empty() && endpoints.len() <= 8 && endpoints.iter().all(HostEndpoint::validate)
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeviceGrant {
    grant_id: Uuid,
    host_id: String,
    device_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    device_name: Option<String>,
    host_ed25519_pub_key: [u8; 32],
    host_noise_public_key: [u8; 32],
    device_key: HardwarePublicKey,
    biometric_key: Option<HardwarePublicKey>,
    candidate_endpoints: Vec<HostEndpoint>,
    reconnect_key: Secret,
    push_key: Secret,
}

impl std::fmt::Debug for DeviceGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceGrant")
            .field("host_id", &self.host_id)
            .field("device_id", &self.device_id)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Display for DeviceGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(self, f)
    }
}

impl DeviceGrant {
    pub fn relay_access(&self) -> Result<RelayAccess> {
        RelayAccess::derive(self.device_id.clone(), &self.reconnect_key, b"device-grant")
    }
    pub fn id(&self) -> Uuid {
        self.grant_id
    }
    pub fn host_id(&self) -> &str {
        &self.host_id
    }
    pub fn device_id(&self) -> &str {
        &self.device_id
    }
    pub fn device_name(&self) -> &str {
        self.device_name.as_deref().unwrap_or(self.device_id())
    }
    pub fn endpoints(&self) -> &[HostEndpoint] {
        &self.candidate_endpoints
    }
    pub fn biometric_key(&self) -> Option<&HardwarePublicKey> {
        self.biometric_key.as_ref()
    }
    pub fn push_key(&self) -> Zeroizing<[u8; 32]> {
        Zeroizing::new(self.push_key.0)
    }

    /// Explicit secret export for the platform credential store and daemon grant database.
    pub fn export_credential(&self) -> Result<Zeroizing<Vec<u8>>> {
        Ok(Zeroizing::new(encode(self)?))
    }

    pub fn import_credential(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > MAX_URI_BYTES {
            return Err(Error::Invalid);
        }
        let grant: Self = decode(bytes)?;
        grant.device_key.validate()?;
        if let Some(key) = &grant.biometric_key {
            key.validate()?;
        }
        if !valid_id(&grant.host_id)
            || !valid_device_id(&grant.device_id)
            || grant
                .device_name
                .as_deref()
                .is_some_and(|name| !valid_device_name(name))
            || !valid_endpoints(grant.endpoints())
        {
            return Err(Error::Invalid);
        }
        Ok(grant)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HandshakeAdmission {
    Pairing(Uuid),
    Reconnect(Uuid),
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HandshakeRequest {
    pub admission: HandshakeAdmission,
    pub frame: Vec<u8>,
}

impl HandshakeRequest {
    pub fn to_frame(&self) -> Result<Vec<u8>> {
        encode(self)
    }

    pub fn from_frame(data: &[u8]) -> Result<Self> {
        if data.len() > MAX_HANDSHAKE_FRAME {
            return Err(Error::Invalid);
        }
        decode(data)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeviceProof {
    device_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    device_name: Option<String>,
    device_key: HardwarePublicKey,
    biometric_key: Option<HardwarePublicKey>,
    signature: Vec<u8>,
}

impl DeviceProof {
    fn challenge(&self, hash: &[u8]) -> Result<Vec<u8>> {
        if let Some(name) = &self.device_name {
            return encode(&(
                "peer.device-proof.v2",
                hash,
                &self.device_id,
                name,
                &self.device_key,
                &self.biometric_key,
            ));
        }
        encode(&(
            "peer.device-proof.v1",
            hash,
            &self.device_id,
            &self.device_key,
            &self.biometric_key,
        ))
    }

    fn verify(&self, hash: &[u8]) -> Result<()> {
        if !valid_device_id(&self.device_id)
            || self
                .device_name
                .as_deref()
                .is_some_and(|name| !valid_device_name(name))
            || self.biometric_key.as_ref() == Some(&self.device_key)
        {
            return Err(Error::Authentication);
        }
        if let Some(key) = &self.biometric_key {
            key.validate()?;
        }
        self.device_key
            .verify(&self.challenge(hash)?, &self.signature)
    }
}

fn valid_device_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 128 && !name.chars().any(char::is_control)
}

enum ClientAdmission {
    Pairing(PairingPayload),
    Reconnect(DeviceGrant),
}

impl ClientAdmission {
    fn facts(&self) -> (&str, &[u8; 32], &[u8; 32], &Secret, HandshakeAdmission) {
        match self {
            Self::Pairing(p) => (
                &p.host_id,
                &p.host_ed25519_pub_key,
                &p.host_noise_public_key,
                &p.one_time_pairing_secret,
                HandshakeAdmission::Pairing(p.pairing_id),
            ),
            Self::Reconnect(g) => (
                &g.host_id,
                &g.host_ed25519_pub_key,
                &g.host_noise_public_key,
                &g.reconnect_key,
                HandshakeAdmission::Reconnect(g.grant_id),
            ),
        }
    }
}

pub struct ClientHandshake {
    noise: HandshakeState,
    hello_digest: [u8; 32],
    admission: ClientAdmission,
    device_id: String,
}

impl ClientHandshake {
    pub fn pair(
        offer: PairingPayload,
        device_id: String,
        now_ms: u64,
    ) -> Result<(Self, HandshakeRequest)> {
        offer.validate(now_ms)?;
        Self::start(ClientAdmission::Pairing(offer), device_id)
    }

    pub fn reconnect(grant: DeviceGrant) -> Result<(Self, HandshakeRequest)> {
        let device_id = grant.device_id.clone();
        Self::start(ClientAdmission::Reconnect(grant), device_id)
    }

    fn start(admission: ClientAdmission, device_id: String) -> Result<(Self, HandshakeRequest)> {
        if !valid_device_id(&device_id) {
            return Err(Error::Invalid);
        }
        let (host_id, ed, remote, psk, kind) = admission.facts();
        let local = Zeroizing::new(random_key()?);
        let prologue = prologue(host_id, ed, kind)?;
        let mut noise = noise_builder(&prologue, &local, psk)?
            .remote_public_key(remote)
            .map_err(auth)?
            .build_initiator()
            .map_err(auth)?;
        let mut frame = vec![0; 128];
        let len = noise.write_message(&[], &mut frame).map_err(auth)?;
        frame.truncate(len);
        Ok((
            Self {
                noise,
                hello_digest: Sha256::digest(&frame).into(),
                admission,
                device_id,
            },
            HandshakeRequest {
                admission: kind,
                frame,
            },
        ))
    }

    pub fn receive(mut self, response: &[u8]) -> Result<ClientConfirmation> {
        let (_, ed, _, secret, admission) = self.admission.facts();
        if let (HandshakeAdmission::Reconnect(grant), Some(signature)) =
            (admission, response.strip_prefix(REVOKED_PREFIX))
        {
            let message = reconnect_rejection_challenge(grant, &self.hello_digest)?;
            crate::identity::verify_ed25519(ed, &message, signature)?;
            return Err(Error::Revoked);
        }
        let before = self.noise.get_handshake_hash().to_vec();
        if response.len() > MAX_HANDSHAKE_FRAME {
            return Err(Error::Invalid);
        }
        let mut signature = [0; 64];
        let len = self
            .noise
            .read_message(response, &mut signature)
            .map_err(auth)?;
        crate::identity::verify_ed25519(ed, &host_challenge(&before)?, &signature[..len])?;
        let hash = self
            .noise
            .get_handshake_hash()
            .try_into()
            .map_err(|_| Error::Authentication)?;
        let keys = if matches!(admission, HandshakeAdmission::Pairing(_)) {
            Some(derive_device_keys(secret, &hash)?)
        } else {
            None
        };
        Ok(ClientConfirmation {
            channel: SecureChannel::new(self.noise, hash)?,
            device_id: self.device_id,
            admission: self.admission,
            keys,
        })
    }
}

pub struct ClientConfirmation {
    channel: SecureChannel,
    admission: ClientAdmission,
    device_id: String,
    keys: Option<DeviceKeys>,
}

impl ClientConfirmation {
    pub fn fingerprint(&self) -> String {
        self.channel.fingerprint()
    }

    /// For initial pairing, the fingerprint must be confirmed by the mobile user.
    pub fn prove(
        self,
        key_store: &dyn HardwareKeyStore,
        confirmation: Option<&str>,
    ) -> Result<(ClientAwaitingGrant, Vec<u8>)> {
        self.prove_with_name(key_store, confirmation, None)
    }

    pub fn prove_with_name(
        mut self,
        key_store: &dyn HardwareKeyStore,
        confirmation: Option<&str>,
        device_name: Option<String>,
    ) -> Result<(ClientAwaitingGrant, Vec<u8>)> {
        if matches!(self.admission, ClientAdmission::Pairing(_))
            && confirmation != Some(self.fingerprint().as_str())
        {
            return Err(Error::Authentication);
        }
        let mut proof = DeviceProof {
            device_id: self.device_id,
            device_name,
            device_key: key_store.public_key()?,
            biometric_key: key_store.biometric_public_key()?,
            signature: Vec::new(),
        };
        if let ClientAdmission::Reconnect(grant) = &self.admission
            && (proof.device_key != grant.device_key || proof.biometric_key != grant.biometric_key)
        {
            return Err(Error::Authentication);
        }
        proof.signature = key_store.sign(&proof.challenge(&self.channel.hash)?)?;
        proof.verify(&self.channel.hash)?;
        let ciphertext = self.channel.seal(&encode(&proof)?)?;
        Ok((
            ClientAwaitingGrant {
                channel: self.channel,
                admission: self.admission,
                proof,
                keys: self.keys,
            },
            ciphertext,
        ))
    }
}

pub struct ClientAwaitingGrant {
    channel: SecureChannel,
    admission: ClientAdmission,
    proof: DeviceProof,
    keys: Option<DeviceKeys>,
}

impl ClientAwaitingGrant {
    pub fn finish(mut self, receipt: &[u8]) -> Result<(DeviceGrant, SecureChannel)> {
        let id = decode::<Uuid>(&self.channel.open(receipt)?)?;
        let grant = match self.admission {
            ClientAdmission::Pairing(offer) => {
                let keys = self.keys.ok_or(Error::Authentication)?;
                new_grant(id, &offer, self.proof, keys)
            }
            ClientAdmission::Reconnect(grant) if grant.grant_id == id => grant,
            _ => return Err(Error::Authentication),
        };
        Ok((grant, self.channel))
    }
}

struct DeviceKeys {
    reconnect: Secret,
    push: Secret,
}

fn derive_device_keys(psk: &Secret, hash: &[u8; 32]) -> Result<DeviceKeys> {
    let hkdf = Hkdf::<Sha256>::new(Some(hash), &psk.0);
    let mut reconnect = Secret([0; 32]);
    let mut push = Secret([0; 32]);
    hkdf.expand(b"peer.device-reconnect.v1", &mut reconnect.0)
        .map_err(auth)?;
    hkdf.expand(b"peer.device-push.v1", &mut push.0)
        .map_err(auth)?;
    Ok(DeviceKeys { reconnect, push })
}

fn new_grant(
    grant_id: Uuid,
    offer: &PairingPayload,
    proof: DeviceProof,
    keys: DeviceKeys,
) -> DeviceGrant {
    DeviceGrant {
        grant_id,
        host_id: offer.host_id.clone(),
        device_id: proof.device_id,
        device_name: proof.device_name,
        host_ed25519_pub_key: offer.host_ed25519_pub_key,
        host_noise_public_key: offer.host_noise_public_key,
        device_key: proof.device_key,
        biometric_key: proof.biometric_key,
        candidate_endpoints: offer.candidate_endpoints.clone(),
        reconnect_key: keys.reconnect,
        push_key: keys.push,
    }
}

pub fn safety_fingerprint(handshake_hash: &[u8; 32]) -> String {
    let hash = Sha256::new()
        .chain_update(b"peer.safety-fingerprint.v1")
        .chain_update(handshake_hash)
        .finalize();
    let prefix = u32::from_be_bytes([hash[0], hash[1], hash[2], hash[3]]);
    format!("{:06}", prefix % 1_000_000)
}

pub struct SecureChannel {
    noise: Option<TransportState>,
    hash: [u8; 32],
}

impl SecureChannel {
    fn new(noise: HandshakeState, hash: [u8; 32]) -> Result<Self> {
        Ok(Self {
            noise: Some(noise.into_transport_mode().map_err(auth)?),
            hash,
        })
    }

    pub fn fingerprint(&self) -> String {
        safety_fingerprint(&self.hash)
    }

    /// A malformed frame or authentication error permanently invalidates this ordered channel.
    pub fn open(&mut self, frame: &[u8]) -> Result<Vec<u8>> {
        let mut noise = self.noise.take().ok_or(Error::Offline)?;
        if !(16..=MAX_NOISE_PLAINTEXT + 16).contains(&frame.len()) {
            return Err(Error::Invalid);
        }
        let mut plaintext = vec![0; frame.len() - 16];
        let len = noise.read_message(frame, &mut plaintext).map_err(auth)?;
        plaintext.truncate(len);
        self.noise = Some(noise);
        Ok(plaintext)
    }

    pub fn seal(&mut self, payload: &[u8]) -> Result<Vec<u8>> {
        if payload.len() > MAX_NOISE_PLAINTEXT {
            return Err(Error::Invalid);
        }
        let mut noise = self.noise.take().ok_or(Error::Offline)?;
        let mut frame = vec![0; payload.len() + 16];
        let len = noise.write_message(payload, &mut frame).map_err(auth)?;
        frame.truncate(len);
        self.noise = Some(noise);
        Ok(frame)
    }
}

fn noise_builder<'a>(
    prologue: &'a [u8],
    key: &'a [u8; 32],
    psk: &'a Secret,
) -> Result<Builder<'a>> {
    Builder::new(PATTERN.parse().map_err(auth)?)
        .local_private_key(key)
        .map_err(auth)?
        .prologue(prologue)
        .map_err(auth)?
        .psk(2, &psk.0)
        .map_err(auth)
}

fn prologue(host_id: &str, ed: &[u8; 32], admission: HandshakeAdmission) -> Result<Vec<u8>> {
    encode(&("peer.mobile-noise.v1", host_id, ed, admission))
}

fn host_challenge(before: &[u8]) -> Result<Vec<u8>> {
    encode(&("peer.host-proof.v1", before))
}

fn auth(_: impl std::fmt::Debug) -> Error {
    Error::Authentication
}

pub(crate) fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(|_| Error::Invalid)
}

pub(crate) fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    serde_json::from_slice(bytes).map_err(|_| Error::Invalid)
}

/// Trusted host persistence. Insert must atomically reject reused pairing IDs
/// and duplicate active devices. Reads must exclude revoked credentials.
pub trait HostGrantStore: Send {
    fn get_by_grant(&self, host_id: &str, grant_id: Uuid) -> Result<Option<DeviceGrant>>;
    fn get_by_device(&self, host_id: &str, device_id: &str) -> Result<Option<DeviceGrant>>;
    fn is_active(&self, host_id: &str, grant_id: Uuid) -> Result<bool> {
        Ok(self.get_by_grant(host_id, grant_id)?.is_some())
    }
    fn insert(&mut self, pairing_id: Uuid, grant: &DeviceGrant, now_ms: u64) -> Result<()>;
    fn revoke(&mut self, host_id: &str, device_id: &str) -> Result<Option<Uuid>>;
}

struct SqliteGrantStore(Connection);

impl HostGrantStore for SqliteGrantStore {
    fn get_by_grant(&self, host_id: &str, grant_id: Uuid) -> Result<Option<DeviceGrant>> {
        let blob = self.0.query_row(
            "SELECT credential FROM peer_device_grants WHERE grant_id=?1 AND host_id=?2 AND revoked=0",
            params![grant_id.to_string(), host_id], |row| row.get::<_, Vec<u8>>(0),
        ).optional()?;
        blob.map(|bytes| DeviceGrant::import_credential(&Zeroizing::new(bytes)))
            .transpose()
    }

    fn get_by_device(&self, host_id: &str, device_id: &str) -> Result<Option<DeviceGrant>> {
        let blob = self.0.query_row(
            "SELECT credential FROM peer_device_grants WHERE host_id=?1 AND device_id=?2 AND revoked=0",
            params![host_id, device_id], |row| row.get::<_, Vec<u8>>(0),
        ).optional()?;
        blob.map(|bytes| DeviceGrant::import_credential(&Zeroizing::new(bytes)))
            .transpose()
    }

    fn is_active(&self, host_id: &str, grant_id: Uuid) -> Result<bool> {
        Ok(self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM peer_device_grants WHERE grant_id=?1 AND host_id=?2 AND revoked=0)",
            params![grant_id.to_string(), host_id], |row| row.get(0),
        )?)
    }

    fn insert(&mut self, pairing_id: Uuid, grant: &DeviceGrant, _now_ms: u64) -> Result<()> {
        let credential = grant.export_credential()?;
        if self.0.execute(
            "INSERT INTO peer_device_grants(grant_id,host_id,device_id,pairing_id,credential)
             VALUES (?1,?2,?3,?4,?5) ON CONFLICT DO NOTHING",
            params![
                grant.id().to_string(),
                grant.host_id(),
                grant.device_id(),
                pairing_id.to_string(),
                &*credential
            ],
        )? != 1
        {
            return Err(Error::Conflict);
        }
        Ok(())
    }

    fn revoke(&mut self, host_id: &str, device_id: &str) -> Result<Option<Uuid>> {
        let id = self.0.query_row(
            "UPDATE peer_device_grants SET revoked=1, credential=x'' WHERE host_id=?1 AND device_id=?2 AND revoked=0 RETURNING grant_id",
            params![host_id, device_id], |row| row.get::<_, String>(0),
        ).optional()?;
        id.map(|value| Uuid::parse_str(&value).map_err(|_| Error::Invalid))
            .transpose()
    }
}

struct RegistryState {
    store: Box<dyn HostGrantStore>,
    offers: HashMap<Uuid, PairingPayload>,
    leases: HashMap<Uuid, watch::Sender<bool>>,
}

#[derive(Clone)]
pub struct HostPairingRegistry {
    host_id: String,
    identity: Arc<HostIdentity>,
    state: Arc<Mutex<RegistryState>>,
}

impl HostPairingRegistry {
    pub fn open(path: impl AsRef<Path>, host_id: String, identity: HostIdentity) -> Result<Self> {
        if !valid_id(&host_id) {
            return Err(Error::Invalid);
        }
        let db = Connection::open(path)?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS peer_device_grants (
               grant_id TEXT PRIMARY KEY, host_id TEXT NOT NULL, device_id TEXT NOT NULL,
               pairing_id TEXT NOT NULL UNIQUE, credential BLOB NOT NULL, revoked INTEGER NOT NULL DEFAULT 0
             );
             CREATE UNIQUE INDEX IF NOT EXISTS peer_one_active_grant
               ON peer_device_grants(host_id, device_id) WHERE revoked=0;",
        )?;
        Self::with_store(host_id, identity, Box::new(SqliteGrantStore(db)))
    }

    pub fn with_store(
        host_id: String,
        identity: HostIdentity,
        store: Box<dyn HostGrantStore>,
    ) -> Result<Self> {
        if !valid_id(&host_id) {
            return Err(Error::Invalid);
        }
        Ok(Self {
            host_id,
            identity: Arc::new(identity),
            state: Arc::new(Mutex::new(RegistryState {
                store,
                offers: HashMap::new(),
                leases: HashMap::new(),
            })),
        })
    }

    pub fn issue_offer(
        &self,
        display_name: String,
        endpoints: Vec<HostEndpoint>,
        now_ms: u64,
    ) -> Result<PairingPayload> {
        let mut offer = PairingPayload {
            host_id: self.host_id.clone(),
            host_display_name: display_name,
            host_ed25519_pub_key: self.identity.ed25519_public_key(),
            host_noise_public_key: self.identity.noise_public_key(),
            one_time_pairing_secret: Secret(random_key()?),
            pairing_id: Uuid::new_v4(),
            candidate_endpoints: endpoints,
            issued_at_ms: now_ms,
            expires_at_ms: now_ms.checked_add(PAIRING_TTL_MS).ok_or(Error::Invalid)?,
            host_signature: Vec::new(),
        };
        offer.host_signature = self
            .identity
            .signing
            .sign(&offer.signing_bytes()?)
            .to_bytes()
            .to_vec();
        offer.validate(now_ms)?;
        offer.to_uri()?;
        let mut state = self.state.lock().map_err(|_| Error::Offline)?;
        state.offers.retain(|_, offer| offer.expires_at_ms > now_ms);
        if state.offers.len() >= 32 {
            return Err(Error::Conflict);
        }
        state.offers.insert(offer.pairing_id, offer.clone());
        Ok(offer)
    }

    pub fn offer_relay_access(&self, id: Uuid, now_ms: u64) -> Result<RelayAccess> {
        let state = self.state.lock().map_err(|_| Error::Offline)?;
        let offer = state.offers.get(&id).ok_or(Error::PairingUnavailable)?;
        if now_ms >= offer.expires_at_ms {
            return Err(Error::Expired);
        }
        offer.relay_access()
    }

    pub fn discard_offer(&self, id: Uuid) {
        if let Ok(mut state) = self.state.lock() {
            state.offers.remove(&id);
        }
    }

    pub fn discard_offers(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.offers.clear();
        }
    }

    pub fn receive(
        &self,
        request: HandshakeRequest,
        now_ms: u64,
    ) -> Result<(HostConfirmation, Vec<u8>)> {
        if request.frame.len() != 96 {
            return Err(Error::Invalid);
        }
        let ed = self.identity.ed25519_public_key();
        let state = self.state.lock().map_err(|_| Error::Offline)?;
        let admission = match request.admission {
            HandshakeAdmission::Pairing(id) => {
                let offer = state.offers.get(&id).ok_or(Error::PairingUnavailable)?;
                offer.validate(now_ms)?;
                ClientAdmission::Pairing(offer.clone())
            }
            HandshakeAdmission::Reconnect(id) => {
                let grant = state
                    .store
                    .get_by_grant(&self.host_id, id)?
                    .ok_or(Error::Revoked)?;
                if grant.host_ed25519_pub_key != ed
                    || grant.host_noise_public_key != self.identity.noise_public_key()
                {
                    return Err(Error::Authentication);
                }
                ClientAdmission::Reconnect(grant)
            }
        };
        drop(state);
        let (_, _, _, secret, kind) = admission.facts();
        let prologue = prologue(&self.host_id, &ed, kind)?;
        let mut noise = noise_builder(&prologue, &self.identity.noise, secret)?
            .build_responder()
            .map_err(auth)?;
        if noise.read_message(&request.frame, &mut []).map_err(auth)? != 0 {
            return Err(Error::Invalid);
        }
        let signature = self
            .identity
            .signing
            .sign(&host_challenge(noise.get_handshake_hash())?);
        let mut frame = vec![0; MAX_HANDSHAKE_FRAME];
        let len = noise
            .write_message(&signature.to_bytes(), &mut frame)
            .map_err(auth)?;
        frame.truncate(len);
        let hash = noise.get_handshake_hash().try_into().map_err(auth)?;
        let channel = SecureChannel::new(noise, hash)?;
        Ok((
            HostConfirmation {
                registry: self.clone(),
                admission,
                channel,
            },
            frame,
        ))
    }

    /// Authenticates a terminal direct reconnect refusal without retaining the
    /// revoked device's session keys. The caller only sends this while enabled.
    pub fn reconnect_rejection(&self, request: &HandshakeRequest) -> Result<Vec<u8>> {
        let HandshakeAdmission::Reconnect(grant) = request.admission else {
            return Err(Error::Invalid);
        };
        if request.frame.len() != 96 {
            return Err(Error::Invalid);
        }
        let state = self.state.lock().map_err(|_| Error::Offline)?;
        if state.store.is_active(&self.host_id, grant)? {
            return Err(Error::Conflict);
        }
        let hello_digest = Sha256::digest(&request.frame).into();
        let challenge = reconnect_rejection_challenge(grant, &hello_digest)?;
        let signature = self.identity.signing.sign(&challenge);
        Ok([REVOKED_PREFIX, &signature.to_bytes()].concat())
    }

    /// On the relay, route metadata identifies the offer/device. Only the raw
    /// Noise message crosses the relay; the direct transport's locator stays out.
    pub fn receive_on_relay(
        &self,
        route_id: &str,
        frame: Vec<u8>,
        now_ms: u64,
    ) -> Result<(HostConfirmation, Vec<u8>)> {
        let admission = if let Some(pair_id) = route_id.strip_prefix(PAIRING_ROUTE_PREFIX) {
            HandshakeAdmission::Pairing(Uuid::parse_str(pair_id).map_err(|_| Error::Invalid)?)
        } else {
            if !valid_device_id(route_id) {
                return Err(Error::Invalid);
            }
            let state = self.state.lock().map_err(|_| Error::Offline)?;
            let grant = state
                .store
                .get_by_device(&self.host_id, route_id)?
                .ok_or(Error::Revoked)?;
            HandshakeAdmission::Reconnect(grant.id())
        };
        self.receive(HandshakeRequest { admission, frame }, now_ms)
    }

    /// The daemon consumes this durable revocation before retiring transport routes and push.
    /// Existing sessions receive a signal and subsequent operations also check the durable row.
    pub fn revoke_device(&self, device_id: &str) -> Result<bool> {
        let mut state = self.state.lock().map_err(|_| Error::Offline)?;
        if let Some(id) = state.store.revoke(&self.host_id, device_id)? {
            if let Some(signal) = state.leases.remove(&id) {
                signal.send_replace(true);
            }
            return Ok(true);
        }
        Ok(false)
    }
    pub async fn revoke_device_and_routes(
        &self,
        device_id: &str,
        adapter: &dyn crate::DeviceRevocationAdapter,
    ) -> Result<()> {
        if !valid_id(device_id) {
            return Err(Error::Invalid);
        }
        self.revoke_device(device_id)?;
        tokio::time::timeout(
            std::time::Duration::from_millis(750),
            adapter.retire(&self.host_id, device_id),
        )
        .await
        .map_err(|_| Error::Offline)?
    }
}

pub struct HostConfirmation {
    registry: HostPairingRegistry,
    admission: ClientAdmission,
    channel: SecureChannel,
}

impl HostConfirmation {
    pub fn pairing_expires_at_ms(&self) -> Option<u64> {
        match &self.admission {
            ClientAdmission::Pairing(offer) => Some(offer.expires_at_ms),
            ClientAdmission::Reconnect(_) => None,
        }
    }

    pub fn pairing_id(&self) -> Option<Uuid> {
        match &self.admission {
            ClientAdmission::Pairing(offer) => Some(offer.pairing_id),
            ClientAdmission::Reconnect(_) => None,
        }
    }

    pub fn fingerprint(&self) -> String {
        self.channel.fingerprint()
    }

    pub fn finish(
        mut self,
        proof: &[u8],
        confirmation: Option<&str>,
        now_ms: u64,
    ) -> Result<(HostSession, Vec<u8>)> {
        let proof: DeviceProof = decode(&self.channel.open(proof)?)?;
        proof.verify(&self.channel.hash)?;
        let mut state = self.registry.state.lock().map_err(|_| Error::Offline)?;
        let grant = match self.admission {
            ClientAdmission::Pairing(offer) => {
                if confirmation != Some(self.channel.fingerprint().as_str()) {
                    return Err(Error::Authentication);
                }
                offer.validate(now_ms)?;
                let current = state
                    .offers
                    .get(&offer.pairing_id)
                    .ok_or(Error::PairingUnavailable)?;
                if !bool::from(
                    current
                        .one_time_pairing_secret
                        .0
                        .ct_eq(&offer.one_time_pairing_secret.0),
                ) {
                    return Err(Error::PairingUnavailable);
                }
                let keys = derive_device_keys(&offer.one_time_pairing_secret, &self.channel.hash)?;
                let grant = new_grant(Uuid::new_v4(), &offer, proof, keys);
                state.store.insert(offer.pairing_id, &grant, now_ms)?;
                state.offers.remove(&offer.pairing_id);
                grant
            }
            ClientAdmission::Reconnect(grant) => {
                if grant.device_id != proof.device_id
                    || grant.device_key != proof.device_key
                    || grant.biometric_key != proof.biometric_key
                {
                    return Err(Error::Authentication);
                }
                ensure_active(&*state.store, &grant)?;
                grant
            }
        };
        let revocation = state
            .leases
            .entry(grant.grant_id)
            .or_insert_with(|| watch::channel(false).0)
            .subscribe();
        drop(state);
        let receipt = self.channel.seal(&encode(&grant.grant_id)?)?;
        Ok((
            HostSession {
                registry: self.registry,
                grant,
                channel: self.channel,
                revocation,
            },
            receipt,
        ))
    }
}

fn reconnect_rejection_challenge(grant: Uuid, hello_digest: &[u8; 32]) -> Result<Vec<u8>> {
    encode(&(REVOKED_PREFIX, grant, hello_digest))
}

fn ensure_active(store: &dyn HostGrantStore, grant: &DeviceGrant) -> Result<()> {
    if store.is_active(grant.host_id(), grant.id())? {
        Ok(())
    } else {
        Err(Error::Revoked)
    }
}

pub struct HostSession {
    registry: HostPairingRegistry,
    grant: DeviceGrant,
    channel: SecureChannel,
    revocation: watch::Receiver<bool>,
}

impl HostSession {
    pub fn revocation(&self) -> watch::Receiver<bool> {
        self.revocation.clone()
    }
    pub fn grant(&self) -> &DeviceGrant {
        &self.grant
    }

    pub(crate) fn with_authorization<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        let state = self.registry.state.lock().map_err(|_| Error::Offline)?;
        ensure_active(&*state.store, &self.grant)?;
        f()
    }

    pub(crate) fn revoked_channel(&mut self, device_id: &str) -> Result<&mut SecureChannel> {
        if self.grant.device_id() != device_id || !*self.revocation.borrow() {
            return Err(Error::Authentication);
        }
        Ok(&mut self.channel)
    }

    pub fn seal(&mut self, plaintext: &[u8]) -> Result<Vec<u8>> {
        self.with_authorization(|| Ok(()))?;
        self.channel.seal(plaintext)
    }

    pub fn open(&mut self, frame: &[u8]) -> Result<Vec<u8>> {
        self.with_authorization(|| Ok(()))?;
        self.channel.open(frame)
    }
}

use crate::{Error, Result};
use ed25519_dalek::{Signature, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "algorithm", content = "publicKey", rename_all = "camelCase")]
pub enum HardwarePublicKey {
    /// Uncompressed SEC1 public key. Secure Enclave and StrongBox sign with ECDSA/SHA-256.
    P256(Vec<u8>),
    Ed25519([u8; 32]),
}

impl HardwarePublicKey {
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::P256(bytes) if bytes.len() == 65 && bytes[0] == 4 => {
                p256::ecdsa::VerifyingKey::from_sec1_bytes(bytes)
                    .map(|_| ())
                    .map_err(|_| Error::Authentication)
            }
            Self::Ed25519(bytes) => ed25519_key(bytes).map(|_| ()),
            _ => Err(Error::Authentication),
        }
    }

    pub fn verify(&self, challenge: &[u8], signature: &[u8]) -> Result<()> {
        self.validate()?;
        match self {
            Self::P256(key) => {
                use p256::ecdsa::signature::Verifier;
                let key = p256::ecdsa::VerifyingKey::from_sec1_bytes(key)
                    .map_err(|_| Error::Authentication)?;
                let signature = p256::ecdsa::Signature::from_der(signature)
                    .map_err(|_| Error::Authentication)?;
                key.verify(challenge, &signature)
                    .map_err(|_| Error::Authentication)
            }
            Self::Ed25519(key) => verify_ed25519(key, challenge, signature),
        }
    }
}

fn ed25519_key(key: &[u8; 32]) -> Result<VerifyingKey> {
    let key = VerifyingKey::from_bytes(key).map_err(|_| Error::Authentication)?;
    if key.is_weak() {
        return Err(Error::Authentication);
    }
    Ok(key)
}

pub(crate) fn verify_ed25519(key: &[u8; 32], data: &[u8], signature: &[u8]) -> Result<()> {
    let signature = Signature::from_slice(signature).map_err(|_| Error::Authentication)?;
    ed25519_key(key)?
        .verify_strict(data, &signature)
        .map_err(|_| Error::Authentication)
}

/// The platform owns key creation and enforces user presence on the separate
/// biometric key when signing an approval challenge.
pub trait HardwareKeyStore: Send + Sync {
    fn public_key(&self) -> Result<HardwarePublicKey>;
    fn sign(&self, challenge: &[u8]) -> Result<Vec<u8>>;
    fn biometric_public_key(&self) -> Result<Option<HardwarePublicKey>>;
    fn sign_with_biometrics<'a>(
        &'a self,
        challenge: &'a [u8],
    ) -> crate::TransportFuture<'a, Vec<u8>>;
}

#[cfg(feature = "test-fixtures")]
pub struct InMemoryHardwareKeyStore {
    identity: SigningKey,
    biometric: SigningKey,
}

#[cfg(feature = "test-fixtures")]
impl InMemoryHardwareKeyStore {
    pub fn new(identity: [u8; 32], biometric: [u8; 32]) -> Self {
        Self {
            identity: SigningKey::from_bytes(&identity),
            biometric: SigningKey::from_bytes(&biometric),
        }
    }
}

#[cfg(feature = "test-fixtures")]
impl HardwareKeyStore for InMemoryHardwareKeyStore {
    fn public_key(&self) -> Result<HardwarePublicKey> {
        Ok(HardwarePublicKey::Ed25519(
            self.identity.verifying_key().to_bytes(),
        ))
    }

    fn sign(&self, challenge: &[u8]) -> Result<Vec<u8>> {
        use ed25519_dalek::Signer;
        Ok(self.identity.sign(challenge).to_bytes().to_vec())
    }

    fn biometric_public_key(&self) -> Result<Option<HardwarePublicKey>> {
        Ok(Some(HardwarePublicKey::Ed25519(
            self.biometric.verifying_key().to_bytes(),
        )))
    }

    fn sign_with_biometrics<'a>(
        &'a self,
        challenge: &'a [u8],
    ) -> crate::TransportFuture<'a, Vec<u8>> {
        use ed25519_dalek::Signer;
        Box::pin(async { Ok(self.biometric.sign(challenge).to_bytes().to_vec()) })
    }
}

/// The daemon loads these independent secrets from its credential store.
pub struct HostIdentity {
    pub(crate) signing: SigningKey,
    pub(crate) noise: Zeroizing<[u8; 32]>,
}

impl HostIdentity {
    pub fn from_keys(signing_seed: [u8; 32], noise_key: [u8; 32]) -> Self {
        Self {
            signing: SigningKey::from_bytes(&signing_seed),
            noise: Zeroizing::new(noise_key),
        }
    }

    pub fn generate() -> Result<Self> {
        Ok(Self::from_keys(crate::random_key()?, crate::random_key()?))
    }

    pub fn ed25519_public_key(&self) -> [u8; 32] {
        self.signing.verifying_key().to_bytes()
    }

    pub fn noise_public_key(&self) -> [u8; 32] {
        PublicKey::from(&StaticSecret::from(*self.noise)).to_bytes()
    }
}

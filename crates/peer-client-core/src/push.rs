use crate::{
    Error, Result,
    pairing::{decode, encode},
    valid_id,
};
use chacha20poly1305::{ChaCha20Poly1305, KeyInit, aead::AeadInPlace};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

const LIMIT: usize = 2048;
const NONCE_BYTES: usize = 12;
const TAG_BYTES: usize = 16;
const HEADER_BYTES: usize = 1 + NONCE_BYTES;
const VERSION: u8 = 1;
const AAD: &[u8] = b"peer.push-envelope.v1";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum PushSummary {
    /// Intentionally has no body field. Native apps render a localized safe prompt.
    HighRiskApproval {
        host_id: String,
        ticket_id: String,
    },
    Approval {
        host_id: String,
        ticket_id: String,
        summary: String,
    },
    Question {
        host_id: String,
        question_id: String,
        summary: String,
    },
    Matter {
        host_id: String,
        matter_id: String,
        summary: String,
    },
    Budget {
        host_id: String,
        summary: String,
    },
    HostFault {
        host_id: String,
        summary: String,
    },
}

impl PushSummary {
    fn validate(&self) -> Result<()> {
        let (host_id, id, text) = match self {
            Self::HighRiskApproval { host_id, ticket_id } => (host_id, Some(ticket_id), None),
            Self::Approval {
                host_id,
                ticket_id,
                summary,
            } => (host_id, Some(ticket_id), Some(summary)),
            Self::Question {
                host_id,
                question_id,
                summary,
            } => (host_id, Some(question_id), Some(summary)),
            Self::Matter {
                host_id,
                matter_id,
                summary,
            } => (host_id, Some(matter_id), Some(summary)),
            Self::Budget { host_id, summary } | Self::HostFault { host_id, summary } => {
                (host_id, None, Some(summary))
            }
        };
        if !valid_id(host_id)
            || id.is_some_and(|id| !valid_id(id))
            || text.is_some_and(|text| text.len() > 1500)
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }
}

pub fn encrypt_push_envelope(key: &[u8; 32], summary: &PushSummary) -> Result<Vec<u8>> {
    summary.validate()?;
    let plaintext = Zeroizing::new(encode(summary)?);
    if HEADER_BYTES + plaintext.len() + TAG_BYTES >= LIMIT {
        return Err(Error::Invalid);
    }
    let mut nonce = [0; NONCE_BYTES];
    getrandom::fill(&mut nonce).map_err(|_| Error::Random)?;
    let mut envelope = Vec::with_capacity(HEADER_BYTES + plaintext.len() + TAG_BYTES);
    envelope.push(VERSION);
    envelope.extend_from_slice(&nonce);
    envelope.extend_from_slice(&plaintext);
    let tag = ChaCha20Poly1305::new(key.into())
        .encrypt_in_place_detached((&nonce).into(), AAD, &mut envelope[HEADER_BYTES..])
        .map_err(|_| Error::Authentication)?;
    envelope.extend_from_slice(&tag);
    Ok(envelope)
}

pub fn decrypt_push_envelope(key: &[u8; 32], envelope: &[u8]) -> Result<PushSummary> {
    if !(HEADER_BYTES + TAG_BYTES..LIMIT).contains(&envelope.len()) || envelope[0] != VERSION {
        return Err(Error::Invalid);
    }
    let (ciphertext, tag) =
        envelope[HEADER_BYTES..].split_at(envelope.len() - HEADER_BYTES - TAG_BYTES);
    let mut plaintext = Zeroizing::new(ciphertext.to_vec());
    let nonce: &[u8; NONCE_BYTES] = envelope[1..HEADER_BYTES]
        .try_into()
        .map_err(|_| Error::Invalid)?;
    let tag: &[u8; TAG_BYTES] = tag.try_into().map_err(|_| Error::Invalid)?;
    ChaCha20Poly1305::new(key.into())
        .decrypt_in_place_detached(nonce.into(), AAD, &mut plaintext, tag.into())
        .map_err(|_| Error::Authentication)?;
    let summary: PushSummary = decode(&plaintext)?;
    summary.validate()?;
    Ok(summary)
}

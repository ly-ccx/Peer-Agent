//! v1 envelopes carry the exact UTF-8 value admitted to the outbox. JSON
//! decoding is for validation and display only, never for computing a digest.
use super::*;
use serde_json::value::RawValue;
use std::io::{Read, Seek, SeekFrom};

const LIMIT: usize = 64 * 1024 * 1024;
pub(super) const MAX_LINE: u64 = (LIMIT + 64 * 1024) as u64;

#[derive(Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope<'a> {
    id: &'a str,
    conversation: &'a str,
    seq: i64,
    digest: &'a str,
    #[serde(borrow)]
    payload: &'a RawValue,
}

fn decode(bytes: &[u8]) -> Result<Value> {
    peer_protocol::decode_unique_json(
        bytes,
        peer_protocol::JsonLimits {
            bytes: LIMIT,
            nodes: 65_536,
            depth: 64,
            string_bytes: LIMIT,
        },
    )
    .map(|v| v.value)
    .map_err(|_| Error::DigestConflict)
}

pub(super) fn encode(payload: &Value) -> Result<String> {
    let body = serde_json::to_string(payload)?;
    decode(body.as_bytes()).map_err(|_| Error::Invalid)?;
    Ok(body)
}

pub(super) fn line(
    id: &str,
    conversation: &str,
    seq: i64,
    digest: &str,
    body: &str,
) -> Result<Vec<u8>> {
    let payload: &RawValue = serde_json::from_str(body).map_err(|_| Error::DigestConflict)?;
    if payload.get() != body || body.contains(['\n', '\r']) || hash(body.as_bytes()) != digest {
        return Err(Error::DigestConflict);
    }
    decode(body.as_bytes())?;
    let mut bytes = serde_json::to_vec(&Envelope {
        id,
        conversation,
        seq,
        digest,
        payload,
    })?;
    bytes.push(b'\n');
    if bytes.len() as u64 > MAX_LINE {
        return Err(Error::DigestConflict);
    }
    Ok(bytes)
}

pub(super) fn verify(bytes: &[u8], id: &str, l: &str, seq: i64, digest: &str) -> Result<Value> {
    let body = bytes.strip_suffix(b"\n").ok_or(Error::DigestConflict)?;
    if bytes.len() as u64 > MAX_LINE || body.contains(&b'\n') {
        return Err(Error::DigestConflict);
    }
    let row: Envelope<'_> = serde_json::from_slice(body).map_err(|_| Error::DigestConflict)?;
    let raw = row.payload.get().as_bytes();
    if row.id != id
        || row.conversation != l
        || row.seq != seq
        || row.digest != digest
        || hash(raw) != digest
    {
        return Err(Error::DigestConflict);
    }
    let mut msg = json!({"id":id,"conversation":l,"seq":seq,"digest":digest});
    msg["payload"] = decode(raw)?;
    Ok(msg)
}

pub(super) fn read(
    file: &mut std::fs::File,
    start: u64,
    end: u64,
    id: &str,
    l: &str,
    seq: i64,
    digest: &str,
) -> Result<Value> {
    let len = end
        .checked_sub(start)
        .filter(|n| (1..=MAX_LINE).contains(n))
        .ok_or(Error::DigestConflict)?;
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.take(len).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != len {
        return Err(Error::Corrupt);
    }
    verify(&bytes, id, l, seq, digest)
}

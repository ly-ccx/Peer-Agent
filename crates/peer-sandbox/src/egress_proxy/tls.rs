use super::request::canonical_domain;
use std::{collections::BTreeSet, io};
use tokio::io::{AsyncRead, AsyncReadExt};

const MAX_RECORD: usize = 16 * 1024;

pub(super) async fn read_client_hello(
    stream: &mut (impl AsyncRead + Unpin),
    domain: &str,
) -> io::Result<Vec<u8>> {
    let mut header = [0; 5];
    stream.read_exact(&mut header).await?;
    let size = u16::from_be_bytes([header[3], header[4]]) as usize;
    // Fragmented and oversized handshakes are explicitly outside this profile.
    if header[0] != 22
        || header[1] != 3
        || !(1..=3).contains(&header[2])
        || !(4..=MAX_RECORD).contains(&size)
    {
        return Err(invalid());
    }
    let mut record = Vec::from(header);
    record.resize(header.len() + size, 0);
    stream.read_exact(&mut record[header.len()..]).await?;
    if client_hello_domain(&record[header.len()..]).as_deref() != Some(domain) {
        return Err(invalid());
    }
    Ok(record)
}

fn client_hello_domain(mut record: &[u8]) -> Option<String> {
    let header = take(&mut record, 4)?;
    if header[0] != 1
        || u32::from_be_bytes([0, header[1], header[2], header[3]]) as usize != record.len()
    {
        return None;
    }
    let version_and_random = take(&mut record, 34)?;
    if !matches!(&version_and_random[..2], [3, 3]) {
        return None;
    }
    let session_len = pop_u8(&mut record)?;
    if session_len > 32 {
        return None;
    }
    take(&mut record, session_len)?;
    let suites_len = pop_u16(&mut record)?;
    if suites_len < 2 || suites_len % 2 != 0 {
        return None;
    }
    take(&mut record, suites_len)?;
    let compression_len = pop_u8(&mut record)?;
    if take(&mut record, compression_len)? != [0] {
        return None;
    }
    let extension_len = pop_u16(&mut record)?;
    if record.len() != extension_len {
        return None;
    }
    let mut types = BTreeSet::new();
    let mut name = None;
    while !record.is_empty() {
        let kind = pop_u16(&mut record)?;
        let length = pop_u16(&mut record)?;
        let mut extension = take(&mut record, length)?;
        // Reject ECH and the historical encrypted SNI extension.
        if kinds_forbidden(kind) || !types.insert(kind) {
            return None;
        }
        if kind == 0 {
            let list_length = pop_u16(&mut extension)?;
            if extension.len() != list_length || pop_u8(&mut extension)? != 0 {
                return None;
            }
            let name_length = pop_u16(&mut extension)?;
            if extension.len() != name_length {
                return None;
            }
            name = canonical_domain(std::str::from_utf8(extension).ok()?);
        }
    }
    name
}

fn kinds_forbidden(kind: usize) -> bool {
    matches!(kind, 0xfe0d | 0xffce)
}

fn take<'a>(bytes: &mut &'a [u8], length: usize) -> Option<&'a [u8]> {
    let (prefix, rest) = bytes.split_at_checked(length)?;
    *bytes = rest;
    Some(prefix)
}

fn pop_u8(bytes: &mut &[u8]) -> Option<usize> {
    Some(*take(bytes, 1)?.first()? as usize)
}

fn pop_u16(bytes: &mut &[u8]) -> Option<usize> {
    Some(u16::from_be_bytes(take(bytes, 2)?.try_into().ok()?) as usize)
}

fn invalid() -> io::Error {
    io::Error::other("CONNECT TLS identity unverified")
}

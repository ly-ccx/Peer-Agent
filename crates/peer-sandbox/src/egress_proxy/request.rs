use super::Protocol;
use std::io;
use tokio::io::{AsyncRead, AsyncReadExt};
use zeroize::Zeroizing;

const MAX_HEAD_BYTES: usize = 16 * 1024;

pub(super) struct Destination {
    pub protocol: Protocol,
    pub domain: String,
    path: String,
}

pub(super) struct Request {
    pub authorization: Zeroizing<String>,
    method: String,
    authority: String,
    host: String,
    forwarded: Zeroizing<Vec<u8>>,
}

pub(super) async fn read(reader: &mut (impl AsyncRead + Unpin)) -> io::Result<Request> {
    // Read exactly one bounded header. Pipelining and request bodies are
    // outside this isolated proxy's HTTP GET/HEAD interface.
    let mut bytes = Zeroizing::new(Vec::new());
    while bytes.len() < MAX_HEAD_BYTES {
        bytes.push(reader.read_u8().await?);
        if bytes.ends_with(b"\r\n\r\n") {
            return parse(&bytes);
        }
    }
    Err(malformed())
}

fn parse(buf: &[u8]) -> io::Result<Request> {
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut request = httparse::Request::new(&mut headers);
    if !matches!(request.parse(buf), Ok(httparse::Status::Complete(n)) if n == buf.len())
        || request.version != Some(1)
    {
        return Err(malformed());
    }
    let method = request.method.ok_or_else(malformed)?;
    let authority = request.path.ok_or_else(malformed)?;
    if !matches!(method, "GET" | "HEAD" | "CONNECT")
        || authority
            .bytes()
            .any(|byte| !byte.is_ascii_graphic() || matches!(byte, b'\\' | b'#'))
    {
        return Err(malformed());
    }
    let mut host = None;
    let mut auth = None;
    let mut forwarded = Zeroizing::new(Vec::new());
    for header in request.headers {
        let name = header.name.to_ascii_lowercase();
        let value = header.value;
        if value.iter().any(|byte| !(0x20..=0x7e).contains(byte)) {
            return Err(malformed());
        }
        match name.as_str() {
            "host" if host.is_none() => {
                host = Some(std::str::from_utf8(value).map_err(|_| malformed())?)
            }
            "proxy-authorization" if auth.is_none() => {
                auth = Some(std::str::from_utf8(value).map_err(|_| malformed())?);
            }
            "connection" | "proxy-connection"
                if value.eq_ignore_ascii_case(b"close")
                    || value.eq_ignore_ascii_case(b"keep-alive") => {}
            "content-length"
            | "transfer-encoding"
            | "upgrade"
            | "host"
            | "proxy-authorization"
            | "connection"
            | "proxy-connection"
            | "expect" => return Err(malformed()),
            "keep-alive" | "te" | "trailer" | "proxy-authenticate" => {}
            _ if method == "CONNECT" => {}
            _ => {
                forwarded.extend_from_slice(name.as_bytes());
                forwarded.extend_from_slice(b": ");
                forwarded.extend_from_slice(value);
                forwarded.extend_from_slice(b"\r\n");
            }
        }
    }
    Ok(Request {
        authorization: Zeroizing::new(auth.unwrap_or_default().to_owned()),
        method: method.to_owned(),
        authority: authority.to_owned(),
        host: host.ok_or_else(malformed)?.to_owned(),
        forwarded,
    })
}

impl Request {
    pub(super) fn destination(&self) -> Option<Destination> {
        let (protocol, authority, path) = if self.method == "CONNECT" {
            (
                Protocol::HttpsConnect,
                self.authority.as_str(),
                String::new(),
            )
        } else {
            let url = self.authority.strip_prefix("http://")?;
            let split = url.find(['/', '?']).unwrap_or(url.len());
            let (authority, path) = url.split_at(split);
            let path = if path.starts_with('/') {
                path.to_owned()
            } else {
                format!("/{path}")
            };
            (Protocol::Http, authority, path)
        };
        let domain = parse_authority(authority, protocol, protocol == Protocol::HttpsConnect)?;
        if parse_authority(&self.host, protocol, false)? != domain {
            return None;
        }
        Some(Destination {
            protocol,
            domain,
            path,
        })
    }

    pub(super) fn http_message(&self, destination: &Destination) -> Vec<u8> {
        let mut bytes = format!(
            "{} {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
            self.method, destination.path, destination.domain
        )
        .into_bytes();
        bytes.extend_from_slice(&self.forwarded);
        bytes.extend_from_slice(b"\r\n");
        bytes
    }
}

fn parse_authority(authority: &str, protocol: Protocol, explicit_port: bool) -> Option<String> {
    let (domain, port) = match authority.split_once(':') {
        Some((domain, port)) => (domain, port),
        None if !explicit_port => return canonical_domain(authority),
        None => return None,
    };
    if port
        != match protocol {
            Protocol::Http => "80",
            Protocol::HttpsConnect => "443",
        }
    {
        return None;
    }
    canonical_domain(domain)
}

pub(super) fn canonical_domain(value: &str) -> Option<String> {
    let value = value.strip_suffix('.').unwrap_or(value);
    if value.len() > 253 || !value.contains('.') {
        return None;
    }
    let mut labels = value.split('.');
    if labels.clone().any(|label| {
        label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    }) || !labels
        .next_back()?
        .as_bytes()
        .first()?
        .is_ascii_alphabetic()
    {
        return None;
    }
    Some(value.to_ascii_lowercase())
}

fn malformed() -> io::Error {
    io::Error::other("malformed proxy request")
}

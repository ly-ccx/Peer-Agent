//! Connection pools are shared only by the fixed official usage origins.
use crate::{CancellationToken, network::Network};
use reqwest::{Client, Method, StatusCode, Url, header::HeaderValue};
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

type Pool = (Instant, Client);
static POOLS: LazyLock<Mutex<HashMap<String, Pool>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
const BODY_LIMIT: usize = 512 * 1024;
const TIMEOUT: Duration = Duration::from_secs(15);

async fn client(url: &Url, cancel: &CancellationToken) -> Result<Client, &'static str> {
    let origin = url.origin().ascii_serialization();
    if let Some((_, client)) = POOLS
        .lock()
        .unwrap()
        .get(&origin)
        .filter(|(at, _)| at.elapsed() < Duration::from_secs(60))
    {
        return Ok(client.clone());
    }
    let network = Network::new().map_err(|_| "network_error")?;
    let client = network
        .prepare(url, cancel)
        .await
        .map_err(|_| "network_error")?
        .builder
        .pool_max_idle_per_host(2)
        .pool_idle_timeout(Duration::from_secs(30))
        .connect_timeout(Duration::from_secs(5))
        .timeout(TIMEOUT)
        .build()
        .map_err(|_| "network_error")?;
    POOLS
        .lock()
        .unwrap()
        .insert(origin, (Instant::now(), client.clone()));
    Ok(client)
}

fn status(code: StatusCode) -> Result<(), &'static str> {
    match code {
        code if code.is_success() => Ok(()),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err("auth_expired"),
        StatusCode::TOO_MANY_REQUESTS => Err("rate_limited"),
        _ => Err("network_error"),
    }
}
fn transport_error(error: reqwest::Error) -> &'static str {
    if error.is_timeout() {
        "timeout"
    } else {
        "network_error"
    }
}

pub(crate) async fn request(
    method: Method,
    raw_url: &str,
    headers: &[(String, String)],
    body: Option<Vec<u8>>,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, &'static str> {
    let read = async {
        let url = Url::parse(raw_url).map_err(|_| "endpoint_not_supported")?;
        let mut request = client(&url, cancel).await?.request(method, url);
        for (key, value) in headers {
            let mut value = HeaderValue::from_str(value).map_err(|_| "auth_expired")?;
            value.set_sensitive(true);
            request = request.header(key.as_str(), value);
        }
        if let Some(body) = body {
            request = request.body(body);
        }
        let mut response = request.send().await.map_err(transport_error)?;
        status(response.status())?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(transport_error)? {
            if bytes.len().saturating_add(chunk.len()) > BODY_LIMIT {
                return Err("invalid_vendor_response");
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    };
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err("CANCELLED"),
        result = tokio::time::timeout(TIMEOUT, read) => result.unwrap_or(Err("timeout")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn redirect_is_never_followed_and_http_errors_are_safe() {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = server.local_addr().unwrap();
        let responses = [
            (302, "network_error"),
            (401, "auth_expired"),
            (429, "rate_limited"),
            (500, "network_error"),
        ];
        let redirects = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let redirected = redirects.local_addr().unwrap();
        let serving = tokio::spawn(async move {
            for (code, _) in responses {
                let (mut stream, _) = server.accept().await.unwrap();
                let mut buffer = [0; 4096];
                let _ = stream.read(&mut buffer).await.unwrap();
                stream.write_all(format!("HTTP/1.1 {code} Test\r\nLocation: http://{redirected}/\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").as_bytes()).await.unwrap();
            }
        });
        for (_, expected) in responses {
            let result = request(
                Method::GET,
                &format!("http://{address}/"),
                &[],
                None,
                &CancellationToken::new(),
            )
            .await;
            assert_eq!(result, Err(expected));
        }
        serving.await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(20), redirects.accept())
                .await
                .is_err()
        );
    }
}

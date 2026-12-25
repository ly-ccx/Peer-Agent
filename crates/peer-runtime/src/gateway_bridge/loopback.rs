//! Private HTTP transport shared by the two Core-owned loopback services.
use bytes::Bytes;
use http::{Request, Response, StatusCode, header};
use http_body_util::{BodyExt, Full, Limited, combinators::UnsyncBoxBody};
use hyper::{body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::{convert::Infallible, future::Future, io, net::SocketAddr, sync::Arc, time::Duration};
use subtle::ConstantTimeEq;
use tokio::{
    net::TcpListener,
    sync::Semaphore,
    time::{Instant, timeout},
};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

pub(crate) type HttpBody = UnsyncBoxBody<Bytes, io::Error>;
pub(crate) type HttpResponse = Response<HttpBody>;
pub(crate) type HttpRequest = Request<Incoming>;

pub(crate) struct Loopback {
    pub(crate) address: SocketAddr,
    pub(crate) closed: CancellationToken,
}

impl Loopback {
    pub(crate) async fn bind_scoped<F, Fut>(
        cancel: &CancellationToken,
        dispatch: F,
    ) -> io::Result<Self>
    where
        F: Fn(HttpRequest) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = HttpResponse> + Send + 'static,
    {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
        let address = listener.local_addr()?;
        let authority = address.to_string();
        let closing = cancel.child_token();
        let closed = closing.clone();
        let dispatch = Arc::new(dispatch);
        tokio::spawn(async move {
            let connections = Arc::new(Semaphore::new(128));
            loop {
                let (socket, _) = tokio::select! {
                    biased;
                    _ = closed.cancelled() => break,
                    received = listener.accept() => match received {
                        Ok(value) => value,
                        Err(_) => break,
                    },
                };
                let Ok(permit) = connections.clone().try_acquire_owned() else {
                    continue;
                };
                let authority = authority.clone();
                let dispatch = dispatch.clone();
                let closed = closed.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    let service = service_fn(move |request: HttpRequest| {
                        let allowed = request
                            .headers()
                            .get(header::HOST)
                            .is_some_and(|host| host.as_bytes() == authority.as_bytes())
                            && !request.headers().contains_key(header::ORIGIN)
                            && request.uri().scheme().is_none()
                            && request.uri().authority().is_none();
                        let dispatch = dispatch.clone();
                        async move {
                            Ok::<_, Infallible>(if allowed {
                                dispatch(request).await
                            } else {
                                json(
                                    StatusCode::FORBIDDEN,
                                    serde_json::json!({"error":"ORIGIN_DENIED"}),
                                )
                            })
                        }
                    });
                    let connection = http1::Builder::new()
                        .keep_alive(false)
                        .timer(TokioTimer::new())
                        .header_read_timeout(Duration::from_secs(5))
                        .serve_connection(TokioIo::new(socket), service);
                    tokio::select! {
                        _ = closed.cancelled() => {}
                        _ = connection => {}
                    }
                });
            }
            closed.cancel();
        });
        Ok(Self {
            address,
            closed: closing,
        })
    }
}

impl Drop for Loopback {
    fn drop(&mut self) {
        self.closed.cancel();
    }
}

#[cfg(unix)]
pub(crate) struct UnixLoopback {
    _dir: tempfile::TempDir,
    socket_dir: std::path::PathBuf,
    socket_path: std::path::PathBuf,
    closed: CancellationToken,
}

#[cfg(unix)]
impl UnixLoopback {
    pub(crate) async fn bind_scoped<F, Fut, S, SFut>(
        cancel: &CancellationToken,
        bearer_token: &str,
        dispatch: F,
        spool_dispatch: S,
    ) -> io::Result<Self>
    where
        F: Fn(HttpRequest) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = HttpResponse> + Send + 'static,
        S: Fn(String, Bytes) -> SFut + Send + Sync + 'static,
        SFut: Future<Output = (u16, String)> + Send + 'static,
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        // Keep socket path short (< 50 bytes) to stay well below macOS SUN_LEN (104 bytes).
        let dir = tempfile::Builder::new()
            .prefix("pctl-")
            .tempdir_in("/tmp")
            .or_else(|_| tempfile::Builder::new().prefix("pctl-").tempdir())?;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
        let socket_dir = dir
            .path()
            .canonicalize()
            .unwrap_or_else(|_| dir.path().to_path_buf());
        let socket_path = socket_dir.join("c.sock");
        let listener = tokio::net::UnixListener::bind(&socket_path)?;
        std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o600))?;
        // Store the attempt-scoped bearer inside the 0700 directory (0600 file) so
        // sandboxed engines that strip `*TOKEN*` env vars never need secrets in argv.
        let auth_path = socket_dir.join(".auth");
        {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&auth_path)?;
            file.write_all(bearer_token.as_bytes())?;
            file.flush()?;
        }
        let closing = cancel.child_token();
        let closed = closing.clone();
        let dispatch = Arc::new(dispatch);
        tokio::spawn(async move {
            let connections = Arc::new(Semaphore::new(128));
            loop {
                let (socket, _) = tokio::select! {
                    biased;
                    _ = closed.cancelled() => break,
                    received = listener.accept() => match received {
                        Ok(value) => value,
                        Err(_) => break,
                    },
                };
                let Ok(permit) = connections.clone().try_acquire_owned() else {
                    continue;
                };
                let dispatch = dispatch.clone();
                let closed = closed.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    let service = service_fn(move |request: HttpRequest| {
                        let host_ok = request
                            .headers()
                            .get(header::HOST)
                            .and_then(|h| h.to_str().ok())
                            .is_some_and(|host| {
                                matches!(host, "localhost" | "127.0.0.1" | "peer-control.local")
                                    || host.starts_with("127.0.0.1:")
                            });
                        let allowed = host_ok
                            && !request.headers().contains_key(header::ORIGIN)
                            && request.uri().scheme().is_none()
                            && request.uri().authority().is_none();
                        let dispatch = dispatch.clone();
                        async move {
                            Ok::<_, Infallible>(if allowed {
                                dispatch(request).await
                            } else {
                                json(
                                    StatusCode::FORBIDDEN,
                                    serde_json::json!({"error":"ORIGIN_DENIED"}),
                                )
                            })
                        }
                    });
                    let connection = http1::Builder::new()
                        .keep_alive(false)
                        .timer(TokioTimer::new())
                        .header_read_timeout(Duration::from_secs(5))
                        .serve_connection(TokioIo::new(socket), service);
                    tokio::select! {
                        _ = closed.cancelled() => {}
                        _ = connection => {}
                    }
                });
            }
            closed.cancel();
        });
        // Atomic request/response file spool in the exact same 0700 socket directory so
        // network-disabled OS sandboxes (e.g. macOS Seatbelt `(deny network*)` with a
        // narrow `writable_roots` grant) can invoke `peer` CLI with zero network syscalls.
        let spool_dir = socket_dir.clone();
        let spool_closed = closing.clone();
        let spool_dispatch = Arc::new(spool_dispatch);
        tokio::spawn(async move {
            let permits = Arc::new(Semaphore::new(32));
            loop {
                tokio::select! {
                    biased;
                    _ = spool_closed.cancelled() => break,
                    _ = tokio::time::sleep(Duration::from_millis(4)) => {}
                }
                let Ok(entries) = std::fs::read_dir(&spool_dir) else {
                    break;
                };
                for entry in entries.flatten() {
                    let name = entry.file_name();
                    let Some(name_str) = name.to_str() else {
                        continue;
                    };
                    let Some(stem) = name_str.strip_suffix(".req") else {
                        continue;
                    };
                    if stem.len() != 32 || !stem.bytes().all(|b| b.is_ascii_hexdigit()) {
                        continue;
                    }
                    let req_path = spool_dir.join(name_str);
                    let Ok(meta) = std::fs::symlink_metadata(&req_path) else {
                        continue;
                    };
                    if !meta.file_type().is_file() || meta.len() > 80 * 1024 {
                        let _ = std::fs::remove_file(&req_path);
                        continue;
                    }
                    let raw = match std::fs::read(&req_path) {
                        Ok(bytes) => {
                            let _ = std::fs::remove_file(&req_path);
                            bytes
                        }
                        Err(_) => continue,
                    };
                    let Ok(permit) = permits.clone().try_acquire_owned() else {
                        continue;
                    };
                    let dispatch = spool_dispatch.clone();
                    let dir_out = spool_dir.clone();
                    let stem = stem.to_owned();
                    tokio::spawn(async move {
                        let _permit = permit;
                        let (status, body_text) =
                            match serde_json::from_slice::<serde_json::Value>(&raw) {
                                Ok(env) => {
                                    let token =
                                        env["token"].as_str().unwrap_or_default().to_owned();
                                    let payload = env["body"].to_string();
                                    dispatch(token, Bytes::from(payload)).await
                                }
                                Err(_) => (400, String::new()),
                            };
                        let reply = serde_json::json!({
                            "status": status,
                            "body": body_text,
                        })
                        .to_string();
                        let tmp_path = dir_out.join(format!("{stem}.res.tmp"));
                        let res_path = dir_out.join(format!("{stem}.res"));
                        if let Ok(mut file) = std::fs::OpenOptions::new()
                            .create_new(true)
                            .write(true)
                            .mode(0o600)
                            .open(&tmp_path)
                        {
                            use std::io::Write;
                            if file.write_all(reply.as_bytes()).is_ok() && file.flush().is_ok() {
                                let _ = std::fs::rename(&tmp_path, &res_path);
                            } else {
                                let _ = std::fs::remove_file(&tmp_path);
                            }
                        }
                    });
                }
            }
        });
        Ok(Self {
            _dir: dir,
            socket_dir,
            socket_path,
            closed: closing,
        })
    }

    pub(crate) fn socket_path(&self) -> &std::path::Path {
        &self.socket_path
    }

    pub(crate) fn socket_dir(&self) -> &std::path::Path {
        &self.socket_dir
    }
}

#[cfg(unix)]
impl Drop for UnixLoopback {
    fn drop(&mut self) {
        self.closed.cancel();
    }
}

pub(crate) fn body(bytes: impl Into<Bytes>) -> HttpBody {
    Full::new(bytes.into())
        .map_err(|never| match never {})
        .boxed_unsync()
}

pub(crate) fn json(status: StatusCode, value: serde_json::Value) -> HttpResponse {
    let mut response = Response::new(body(value.to_string()));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json"),
    );
    response
}

pub(crate) async fn read_body(incoming: Incoming, limit: usize) -> Result<Bytes, StatusCode> {
    timeout(
        Duration::from_secs(10),
        Limited::new(incoming, limit).collect(),
    )
    .await
    .map_err(|_| StatusCode::REQUEST_TIMEOUT)?
    .map(|value| value.to_bytes())
    .map_err(|err| {
        if err.is::<http_body_util::LengthLimitError>() {
            StatusCode::PAYLOAD_TOO_LARGE
        } else {
            StatusCode::BAD_REQUEST
        }
    })
}

pub(crate) struct Bearer(Zeroizing<String>);

impl Bearer {
    pub(crate) fn generate() -> io::Result<Self> {
        use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
        let mut entropy = Zeroizing::new([0u8; 32]);
        getrandom::fill(&mut *entropy)
            .map_err(|_| io::Error::other("loopback entropy unavailable"))?;
        Ok(Self(Zeroizing::new(
            URL_SAFE_NO_PAD.encode(entropy.as_slice()),
        )))
    }

    pub(crate) fn expose(&self) -> &str {
        &self.0
    }

    pub(crate) fn matches(&self, candidate: &[u8]) -> bool {
        bool::from(self.0.as_bytes().ct_eq(candidate))
    }
}

pub(crate) fn bearer(headers: &http::HeaderMap) -> Option<&[u8]> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let (scheme, value) = values.next()?.to_str().ok()?.split_once(' ')?;
    (values.next().is_none() && scheme.eq_ignore_ascii_case("bearer")).then_some(value.as_bytes())
}

pub(crate) struct Bucket {
    tokens: f64,
    updated: Instant,
}

impl Bucket {
    pub(crate) fn new(burst: u32) -> Self {
        Self {
            tokens: f64::from(burst),
            updated: Instant::now(),
        }
    }

    pub(crate) fn take(&mut self, burst: u32, requests_per_minute: u32) -> bool {
        let now = Instant::now();
        self.tokens = (self.tokens
            + now.duration_since(self.updated).as_secs_f64() * f64::from(requests_per_minute)
                / 60.0)
            .min(f64::from(burst));
        self.updated = now;
        if self.tokens < 1.0 {
            return false;
        }
        self.tokens -= 1.0;
        true
    }
}

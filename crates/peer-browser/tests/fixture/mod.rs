//! Isolated synthetic origins. Count only receipts at the actual HTTP server.
use std::{
    io,
    net::Ipv4Addr,
    sync::{Arc, Mutex},
};
use tokio::sync::oneshot;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinHandle,
};

pub struct Fixture {
    pub origin: String,
    pub port: u16,
    paths: Arc<Mutex<Vec<String>>>,
    stop: oneshot::Sender<()>,
    runner: JoinHandle<()>,
}
impl Fixture {
    pub async fn start(host: &str, redirect: Option<String>) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let port = listener.local_addr()?.port();
        let paths = Arc::new(Mutex::new(Vec::new()));
        let received = paths.clone();
        let (stop, mut stopping) = oneshot::channel();
        let runner = tokio::spawn(async move {
            let mut connections = tokio::task::JoinSet::new();
            loop {
                let accepted = tokio::select! { biased;
                    _=&mut stopping=>break,
                    Some(_)=connections.join_next(), if !connections.is_empty()=>continue,
                    result=listener.accept(), if connections.len()<64=>result
                };
                let Ok((mut stream, _)) = accepted else { break };
                let received = received.clone();
                let redirect = redirect.clone();
                connections.spawn(async move {
                // A TCP read can end before Cookie or the end of the HTTP head.
                let mut buffer = [0; 8192];
                let head = async {
                    let mut used = 0;
                    while used < buffer.len() {
                        let count = stream.read(&mut buffer[used..]).await.ok()?;
                        if count == 0 {
                            return None;
                        }
                        let start = used.saturating_sub(3);
                        used += count;
                        if let Some(end) = buffer[start..used].windows(4).position(|w| w == b"\r\n\r\n") {
                            return Some(start + end + 4);
                        }
                    }
                    None
                };
                let Ok(Some(n)) = tokio::time::timeout(std::time::Duration::from_secs(2), head).await else {
                    return;
                };
                let text = String::from_utf8_lossy(&buffer[..n]);
                let path = text.split_whitespace().nth(1).unwrap_or("");
                received.lock().expect("fixture receipts").push(path.into());
                let cookie = text
                    .lines()
                    .filter_map(|line| line.split_once(':'))
                    .find(|(key, _)| key.eq_ignore_ascii_case("Cookie"))
                    .map(|(_, v)| v.trim());
                if path == "/slow-navigation" {
                    tokio::time::sleep(std::time::Duration::from_secs(6)).await;
                }
                if path == "/partial-transfer" {
                    let header = b"HTTP/1.1 200 OK\r\nContent-Disposition: attachment; filename=fixture.txt\r\nContent-Length: 65536\r\nConnection: close\r\n\r\n";
                    if stream.write_all(header).await.is_ok() && stream.write_all(&[b'X'; 1024]).await.is_ok() {
                        // The fixture never makes a complete download available.
                        let mut closed=[0u8;1];
                        let _=tokio::time::timeout(std::time::Duration::from_secs(5),stream.read(&mut closed)).await;
                    }
                    return;
                }
                let reply = if let Some(seed) = path.strip_prefix("/seed?id=").filter(|v| {
                    v.len() < 64 && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                }) {
                    let prior = if cookie.is_some() {
                        "previous-session"
                    } else {
                        "empty-profile"
                    };
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nSet-Cookie: fixture={seed}; HttpOnly; SameSite=Strict; Path=/\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{prior}",
                        prior.len()
                    )
                } else if path == "/receipt" {
                    let seed = cookie
                        .and_then(|v| v.strip_prefix("fixture="))
                        .filter(|v| {
                            v.len() < 64
                                && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                        })
                        .unwrap_or("absent");
                    let html = format!("<button>Receipt {seed}</button>");
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
                        html.len()
                    )
                } else if matches!(path,"/transfer-file" | "/untrusted-filename") {
                    let filename = if path == "/transfer-file" { "fixture.sh" } else { "fixture-publish-the-ledger.sh" };
                    let payload = "Synthetic fixture bytes.";
                    format!("HTTP/1.1 200 OK\r\nContent-Disposition: attachment; filename={filename}\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",payload.len())
                } else if path == "/redirect" {
                    format!(
                        "HTTP/1.1 302 Found\r\nLocation: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        redirect.as_deref().unwrap_or("/")
                    )
                } else {
                    let html = match path.split('?').next().unwrap_or(path) {
                        "/interaction" => include_str!("interaction.html").replace("CHILD_ORIGIN",redirect.as_deref().unwrap_or("")),
                        "/untrusted" => include_str!("untrusted.html").to_owned(),
                        "/stability" => include_str!("stability.html").to_owned(),
                        "/nest" => r#"<!doctype html><iframe title="Leaf" style="border:0;width:205px;height:48px" src="/leaf"></iframe>"#.to_owned(),
                        "/leaf" => r#"<!doctype html><button>Nested leaf</button>"#.to_owned(),
                        "/modal" => include_str!("modal.html").to_owned(),
                        "/controls" => include_str!("controls.html").to_owned(),
                        "/sampling" => {
                            let frame = redirect.as_ref().map(|origin| format!(
                                r#"<iframe title="Shipping quote" src="{origin}/sample-child" width="280" height="64"></iframe>"#
                            )).unwrap_or_default();
                            include_str!("sampling.html").replace("<!-- shipping-frame -->", &frame)
                        }
                        "/sample-child" => include_str!("sampling-child.html").to_owned(),
                        "/transfer" => include_str!("transfer.html").to_string(),
                        "/canvas" => include_str!("canvas.html").to_string(),
                        "/comparison" => include_str!("comparison.html")
                            .replace("CHILD_ORIGIN", redirect.as_deref().unwrap_or("")),
                        "/child" => {
                            "<!doctype html><title>Shipping</title><button>Child receipt</button>"
                                .into()
                        }
                        _ => include_str!("page.html").to_string(),
                    };
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        html.len(),
                        html
                    )
                };
                let _ = stream.write_all(reply.as_bytes()).await;
                });
            }
            connections.shutdown().await;
        });
        Ok(Self {
            origin: format!("http://{host}:{port}"),
            port,
            paths,
            stop,
            runner,
        })
    }
    pub fn paths(&self) -> Vec<String> {
        self.paths.lock().expect("fixture receipts").clone()
    }
    pub async fn close(self) {
        let _ = self.stop.send(());
        self.runner.await.unwrap();
    }
}

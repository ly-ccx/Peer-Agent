//! Discovery is limited to the endpoint file selected by the local user.
use crate::{
    BrowserError, CancellationToken, CdpTarget, CdpTransport, Method, WebSocketCdpTransport,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{fs, io::Read, path::Path, sync::Arc, time::Duration};
use tokio::time::{Instant, timeout_at};

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TabChoice {
    pub target_id: String,
    pub origin: String,
}
pub struct ExternalInstance {
    pub(crate) transport: Arc<WebSocketCdpTransport>,
    pub tabs: Vec<TabChoice>,
    expires: Instant,
}
pub struct SelectedTab {
    pub(crate) transport: Arc<WebSocketCdpTransport>,
    pub(crate) target_id: String,
    pub origin: String,
    pub expires: Instant,
}

fn eligible(info: &Value) -> Option<TabChoice> {
    if info["type"] != "page" {
        return None;
    }
    let url = url::Url::parse(info["url"].as_str()?).ok()?;
    let id = info["targetId"].as_str()?;
    if !matches!(url.scheme(), "https" | "http")
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || id.len() > 128
        || id.is_empty()
        || !id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
    {
        return None;
    }
    Some(TabChoice {
        target_id: id.into(),
        origin: url.origin().ascii_serialization(),
    })
}

impl ExternalInstance {
    /// Paths and websocket addresses never leave discovery as tool results.
    pub async fn discover(file: &Path, cancel: &CancellationToken) -> Result<Self, BrowserError> {
        let invalid = BrowserError::TargetKindUnavailable;
        if !file.is_absolute()
            || file.file_name().and_then(|n| n.to_str()) != Some("DevToolsActivePort")
        {
            return Err(invalid);
        }
        let metadata = fs::symlink_metadata(file).map_err(|_| invalid)?;
        if !metadata.is_file() || metadata.len() > 512 {
            return Err(invalid);
        }
        let mut contents = String::new();
        fs::File::open(file)
            .map_err(|_| invalid)?
            .take(513)
            .read_to_string(&mut contents)
            .map_err(|_| invalid)?;
        let mut lines = contents.lines();
        let port = lines
            .next()
            .and_then(|s| s.parse::<u16>().ok())
            .ok_or(invalid)?;
        let path = lines.next().unwrap_or("/devtools/browser");
        if lines.next().is_some() {
            return Err(invalid);
        }
        let expires = Instant::now() + Duration::from_secs(60);
        let connection = tokio::select! {biased;_=cancel.cancelled()=>return Err(BrowserError::Cancelled),r=timeout_at(expires,WebSocketCdpTransport::connect_endpoint(port,path,true))=>r.map_err(|_|BrowserError::Timeout)??};
        let transport = Arc::new(connection);
        let targets = transport
            .call(
                &CdpTarget::Browser,
                Method::Targets,
                json!({}),
                cancel,
                Duration::from_secs(5),
            )
            .await?;
        let tabs = targets["targetInfos"]
            .as_array()
            .ok_or(invalid)?
            .iter()
            .filter_map(eligible)
            .take(128)
            .collect();
        Ok(Self {
            transport,
            tabs,
            expires,
        })
    }
    pub fn select(self, target: &str, ttl: Duration) -> Result<SelectedTab, BrowserError> {
        if Instant::now() >= self.expires || ttl.is_zero() || ttl > Duration::from_secs(15 * 60) {
            return Err(BrowserError::Timeout);
        }
        let tab = self
            .tabs
            .iter()
            .find(|t| t.target_id == target)
            .ok_or(BrowserError::TargetKindUnavailable)?;
        self.transport.select_tab(target)?;
        let expires = Instant::now() + ttl;
        let weak = Arc::downgrade(&self.transport);
        tokio::spawn(async move {
            tokio::time::sleep_until(expires).await;
            if let Some(socket) = weak.upgrade() {
                socket.disconnect();
            }
        });
        Ok(SelectedTab {
            transport: self.transport,
            target_id: target.into(),
            origin: tab.origin.clone(),
            expires,
        })
    }
}
impl SelectedTab {
    pub fn generation(&self) -> u64 {
        self.transport.generation()
    }
    pub fn disconnect(&self) {
        self.transport.disconnect();
    }
    pub fn connection(&self) -> CancellationToken {
        self.transport.connection_cancel()
    }
    pub(crate) async fn verify(&self, cancel: &CancellationToken) -> Result<(), BrowserError> {
        if Instant::now() >= self.expires {
            return Err(BrowserError::Timeout);
        }
        let targets = self
            .transport
            .call(
                &CdpTarget::Browser,
                Method::Targets,
                json!({}),
                cancel,
                Duration::from_secs(3),
            )
            .await?;
        if targets["targetInfos"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(eligible)
            .any(|t| t.target_id == self.target_id && t.origin == self.origin)
        {
            Ok(())
        } else {
            Err(BrowserError::StaleElementRef)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::managed::{Owner, TargetManager};
    use std::{collections::BTreeSet, process::Stdio};
    use tokio::process::Command;
    fn owner() -> Owner {
        Owner {
            bot: "test-bot".into(),
            conversation: "test-conversation".into(),
            target_key: "page".into(),
        }
    }
    async fn tabs(remote: &WebSocketCdpTransport) -> BTreeSet<String> {
        remote
            .call(
                &CdpTarget::Browser,
                Method::Targets,
                json!({}),
                &CancellationToken::new(),
                Duration::from_secs(3),
            )
            .await
            .unwrap()["targetInfos"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| t["type"] == "page")
            .map(|t| t["targetId"].as_str().unwrap().into())
            .collect()
    }

    #[tokio::test]
    async fn chrome_consent_loopback_requires_a_fresh_request_after_every_disconnect() {
        use futures_util::{SinkExt, StreamExt};
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
        };
        use tokio_tungstenite::{accept_async, tungstenite::Message};

        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("DevToolsActivePort");
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        // Chrome's interactive endpoint can publish just the port.
        fs::write(&file, listener.local_addr().unwrap().port().to_string()).unwrap();
        let stop = CancellationToken::new();
        let reject = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut line = [0; 1024];
            let n = socket.read(&mut line).await.unwrap();
            assert!(line[..n].starts_with(b"GET /devtools/browser HTTP/1.1"));
            socket
                .write_all(
                    b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
        };
        let (result, ()) = tokio::join!(ExternalInstance::discover(&file, &stop), reject);
        assert!(matches!(result, Err(BrowserError::Disconnected)));
        let mut previous = None;
        for server_disconnect in [true, false] {
            // Neither rejection nor disconnection triggers a background reconnect.
            assert!(
                tokio::time::timeout(Duration::from_millis(50), listener.accept())
                    .await
                    .is_err()
            );
            let permit = async {
                let mut socket = accept_async(listener.accept().await.unwrap().0)
                    .await
                    .unwrap();
                let request: Value =
                    serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap())
                        .unwrap();
                assert_eq!(request["method"], "Target.getTargets");
                socket
                    .send(Message::text(
                        json!({"id":request["id"],"result":{"targetInfos":[
                            {"type":"page","targetId":"chosen","url":"https://example.test/tab"}
                        ]}})
                        .to_string(),
                    ))
                    .await
                    .unwrap();
                socket
            };
            let (found, mut socket) =
                tokio::join!(ExternalInstance::discover(&file, &stop), permit);
            let tab = found
                .unwrap()
                .select("chosen", Duration::from_secs(20))
                .unwrap();
            assert_ne!(previous, Some(tab.generation()));
            previous = Some(tab.generation());
            if server_disconnect {
                socket.close(None).await.unwrap();
            } else {
                tab.disconnect();
            }
            tokio::time::timeout(Duration::from_secs(2), tab.connection().cancelled())
                .await
                .unwrap();
            assert!(tab.verify(&stop).await.is_err());
            assert!(
                socket
                    .next()
                    .await
                    .is_none_or(|frame| frame.is_err() || frame.is_ok_and(|f| f.is_close()))
            );
        }
        let stall = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0; 1024];
            assert!(socket.read(&mut buf).await.unwrap() > 0);
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(61)).await;
            assert_eq!(socket.read(&mut buf).await.unwrap(), 0);
        };
        let (result, ()) = tokio::join!(ExternalInstance::discover(&file, &stop), stall);
        assert!(matches!(result, Err(BrowserError::Timeout)));
    }

    #[tokio::test]
    #[ignore = "spawned by external_tabs_survive_every_peer_exit"]
    async fn external_worker() {
        let Some(path) = std::env::var_os("PEER_M08_FIXTURE_PATH") else {
            return;
        };
        let path = Path::new(&path);
        let stop = CancellationToken::new();
        let found = ExternalInstance::discover(&path.join("DevToolsActivePort"), &stop)
            .await
            .unwrap();
        let tab = found
            .select(
                &std::env::var("PEER_M08_TAB").unwrap(),
                Duration::from_secs(30),
            )
            .unwrap();
        let manager = TargetManager::default();
        manager.open_external(owner(), &tab, &stop).await.unwrap();
        fs::write(path.join("peer-test-attached"), []).unwrap();
        std::future::pending::<()>().await;
    }

    #[tokio::test]
    #[ignore = "real isolated external Chromium and a killed Peer subprocess"]
    async fn external_tabs_survive_every_peer_exit() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("DevToolsActivePort");
        let stop = CancellationToken::new();
        let site = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let url = format!("http://{}/one", site.local_addr().unwrap());
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            while let Ok((mut connection, _)) = site.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0; 2048];
                    let _ = connection.read(&mut buf).await;
                    let _ = connection
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK",
                        )
                        .await;
                });
            }
        });
        let mut browser = Command::new(crate::managed::executable().unwrap())
            .arg(format!("--user-data-dir={}", home.path().display()))
            .args([
                "--headless=new",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-background-networking",
                "--remote-debugging-port=0",
                "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1",
                &url,
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let pid = browser.id().unwrap();
        let control = tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                if let Ok(v) = ExternalInstance::discover(&file, &stop).await
                    && !v.tabs.is_empty()
                {
                    break v;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap();
        let wire = fs::read_to_string(&file).unwrap();
        let mut lines = wire.lines();
        let inspector = WebSocketCdpTransport::connect(
            lines.next().unwrap().parse().unwrap(),
            lines.next().unwrap(),
        )
        .await
        .unwrap();
        inspector
            .call(
                &CdpTarget::Browser,
                Method::CreateTarget,
                json!({"url":url.replace("/one","/two")}),
                &stop,
                Duration::from_secs(3),
            )
            .await
            .unwrap();
        let expected = tabs(&inspector).await;
        assert_eq!(expected.len(), 2);
        let chosen = control.tabs[0].target_id.clone();
        drop(control);
        for scenario in [
            "deny",
            "expired",
            "disconnect",
            "revoke",
            "core_stop",
            "worker_crash",
        ] {
            let found = ExternalInstance::discover(&file, &stop).await.unwrap();
            let manager = TargetManager::default();
            if scenario == "deny" {
                drop(found);
            } else if scenario == "worker_crash" {
                drop(found);
                let mut child = Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "explicit_attach::tests::external_worker",
                        "--ignored",
                        "--test-threads=1",
                    ])
                    .env("PEER_M08_TAB", &chosen)
                    .env("PEER_M08_FIXTURE_PATH", home.path())
                    .kill_on_drop(true)
                    .spawn()
                    .unwrap();
                tokio::time::timeout(Duration::from_secs(15), async {
                    while !home.path().join("peer-test-attached").is_file() {
                        assert!(child.try_wait().unwrap().is_none());
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                })
                .await
                .unwrap();
                child.kill().await.unwrap();
            } else {
                let ttl = if scenario == "expired" {
                    Duration::from_secs(2)
                } else {
                    Duration::from_secs(15)
                };
                let selected = found.select(&chosen, ttl).unwrap();
                assert!(matches!(
                    selected
                        .transport
                        .call(
                            &CdpTarget::Browser,
                            Method::Close,
                            json!({}),
                            &stop,
                            Duration::from_secs(1)
                        )
                        .await,
                    Err(BrowserError::UnsupportedCapability)
                ));
                manager
                    .open_external(owner(), &selected, &stop)
                    .await
                    .unwrap();
                match scenario {
                    "expired" => {
                        tokio::time::timeout(
                            Duration::from_secs(3),
                            selected.connection().cancelled(),
                        )
                        .await
                        .unwrap();
                    }
                    "revoke" => selected.disconnect(),
                    "core_stop" => manager.close_all().await.unwrap(),
                    _ => manager.close(&owner()).await.unwrap(),
                }
                assert!(manager.target(&owner()).is_err());
            }
            assert!(browser.try_wait().unwrap().is_none());
            assert_eq!(expected, tabs(&inspector).await);
            println!("scenario={scenario} external_pid={pid} alive=true same_tabs=2 closed_tabs=0");
        }
        inspector
            .call(
                &CdpTarget::Browser,
                Method::Close,
                json!({}),
                &stop,
                Duration::from_secs(3),
            )
            .await
            .ok();
        tokio::time::timeout(Duration::from_secs(8), browser.wait())
            .await
            .unwrap()
            .unwrap();
    }
}

#[cfg(test)]
mod chrome_consent {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        process::Command,
    };

    /// Manual gate. Chrome creates the endpoint file when the participant enables
    /// remote debugging. Only this test's temporary profile and child PID are used.
    #[tokio::test]
    #[ignore = "requires a participant to decline and then permit Chrome's own connection dialog"]
    async fn explicit_chrome_consent() {
        assert_eq!(
            std::env::var("PEER_INTERACTIVE_CHROME_CONSENT").as_deref(),
            Ok("1")
        );
        let home = tempfile::tempdir().unwrap();
        let server = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let origin = format!("http://{}", server.local_addr().unwrap());
        let serve = tokio::spawn(async move {
            while let Ok((mut socket, _)) = server.accept().await {
                tokio::spawn(async move {
                    let mut request = [0; 2048];
                    let _ = socket.read(&mut request).await;
                    let _=socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<title>Peer M08 consent fixture</title>Peer M08 isolated tab").await;
                });
            }
        });
        let mut chrome = Command::new(crate::managed::executable().unwrap())
            .arg(format!("--user-data-dir={}", home.path().display()))
            .args([
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-background-networking",
                "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1",
                &origin,
                "chrome://inspect/#remote-debugging",
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let file = home.path().join("DevToolsActivePort");
        println!(
            "fixture_pid={} fixture_origin={origin} waiting_for_participant",
            chrome.id().unwrap()
        );
        tokio::time::timeout(Duration::from_secs(600), async {
            while !file.exists() {
                assert!(chrome.try_wait().unwrap().is_none());
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        })
        .await
        .expect("Chrome remote debugging was not enabled in the isolated window");
        let cancel = CancellationToken::new();
        println!("Decline the first Chrome connection");
        let rejected = ExternalInstance::discover(&file, &cancel).await;
        assert!(matches!(
            rejected,
            Err(BrowserError::Disconnected | BrowserError::Protocol)
        ));
        assert!(chrome.try_wait().unwrap().is_none());
        println!("declined=true alive=true; allow the second Chrome connection");
        let found = ExternalInstance::discover(&file, &cancel).await.unwrap();
        let mut candidates = found.tabs.iter().filter(|t| t.origin == origin);
        let id = candidates
            .next()
            .expect("isolated origin present")
            .target_id
            .clone();
        assert!(candidates.next().is_none());
        let before = found
            .transport
            .call(
                &CdpTarget::Browser,
                Method::Targets,
                json!({}),
                &cancel,
                Duration::from_secs(4),
            )
            .await
            .unwrap();
        let selected = found.select(&id, Duration::from_secs(60)).unwrap();
        let manager = crate::managed::TargetManager::default();
        let owner = crate::managed::Owner {
            bot: "manual-fixture".into(),
            conversation: "manual".into(),
            target_key: "page".into(),
        };
        manager
            .open_external(owner.clone(), &selected, &cancel)
            .await
            .unwrap();
        manager.close(&owner).await.unwrap();
        assert!(chrome.try_wait().unwrap().is_none());
        println!(
            "detached=true alive=true; allow a final read-only connection to verify the same tabs"
        );
        let reopened = ExternalInstance::discover(&file, &cancel).await.unwrap();
        let after = reopened
            .transport
            .call(
                &CdpTarget::Browser,
                Method::Targets,
                json!({}),
                &cancel,
                Duration::from_secs(4),
            )
            .await
            .unwrap();
        let pages = |r: Value| {
            r["targetInfos"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|t| t["type"] == "page")
                .map(|t| t["targetId"].as_str().unwrap().to_owned())
                .collect::<std::collections::BTreeSet<_>>()
        };
        let before = pages(before);
        assert_eq!(before, pages(after));
        assert!(before.contains(&id));
        println!(
            "pid={} alive=true original_tabs={} closed_tabs=0",
            chrome.id().unwrap(),
            before.len()
        );
        drop(reopened);
        chrome.kill().await.unwrap();
        serve.abort();
    }
}

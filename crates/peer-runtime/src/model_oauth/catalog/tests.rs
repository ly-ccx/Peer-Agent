use super::*;
use std::{
    net::TcpListener,
    sync::atomic::{AtomicUsize, Ordering},
};

const DATA: &str = r#"{"models":[
 {"slug":"future.safe-7","visibility":"list","priority":2},
 {"slug":"secret-hidden","visibility":"hide"},
 {"slug":"gpt-6.3-astra","priority":1,"visibility":"list","context_window":333333,
  "input_modalities":["image"],"default_reasoning_level":"medium",
  "supported_reasoning_levels":[{"effort":"low"},{"effort":"medium"},{"effort":"high"},{"effort":"xhigh"},{"effort":"max"},{"effort":"ultra"},{"effort":"persistent"}],
  "model_messages":{"instructions_template":"ignored-secret"}},
 {"slug":"future.safe-7","visibility":"list","priority":44},
 {"slug":"gpt-6.9-future","visibility":"list","supported_reasoning_levels":[{"effort":"future"}]}]}"#;
#[test]
fn whitelist_keeps_future_efforts_and_distinguishes_corruption() {
    assert_eq!(default_model(), "gpt-6.2-astra");
    let rows = decode(DATA.as_bytes()).unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].id, "gpt-6.3-astra");
    assert!(rows[0].supports_vision);
    assert_eq!(rows[0].reasoning_effort_values.len(), 7);
    assert_eq!(rows[2].reasoning_effort_values, ["future"]);
    assert!(decode(br#"{"models":[]}"#).unwrap().is_empty());
    assert!(decode(br#"{}"#).is_err());
    assert!(decode(br#"{"models":[{"slug":"../bad","visibility":"list"}]}"#).is_err());
}
struct Fixture {
    root: tempfile::TempDir,
    cancel: CancellationToken,
    oauth: ModelOAuth,
    count: Arc<AtomicUsize>,
    server: Option<std::thread::JoinHandle<()>>,
}
impl Fixture {
    async fn new(statuses: &'static [u16]) -> Self {
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        std::fs::write(home.join(".native-cli-fixture"), "isolated").unwrap();
        std::fs::write(home.join(".synthetic-vault-key"), [17u8; 32]).unwrap();
        let config = json!({"version":2,"channels":[{"id":"group","authMethod":"oauth_chatgpt","oauthConfigured":true}],"models":[{"id":"entry","groupId":"group","model":"gpt-6.9-future"}]});
        std::fs::write(home.join("llm-providers.json"), config.to_string()).unwrap();
        let path = super::super::tests::vault_fixture();
        let helper = HelperClient::new(&path, home, Duration::from_secs(10)).unwrap();
        let cancel = CancellationToken::new();
        let key = "model/group/oauth-tokens";
        helper.set(key,&json!({"access":"mock-access","refresh":"mock-refresh","expires":now_ms().unwrap()+3600000,"accountId":"mock-account"}).to_string(),&cancel).await.unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::fs::write(
            home.join(".native-model-oauth-fixture.json"),
            json!({"modelBaseUrl":base,"tokenUrl":format!("{base}/token")}).to_string(),
        )
        .unwrap();
        let oauth = ModelOAuth::load_with_helper(
            home,
            key,
            "oauth_chatgpt",
            ModelBinding::new(home, &config, &json!({"modelProviderId":"entry"})).unwrap(),
            helper,
            &cancel,
        )
        .await
        .unwrap();
        let count = Arc::new(AtomicUsize::new(0));
        let calls = count.clone();
        let stop = cancel.clone();
        let server = std::thread::spawn(move || {
            // Reserve the loopback endpoint and let the client time out. A dropped
            // listener can be reused or answered by a system proxy with HTTP 5xx.
            while statuses.is_empty() && !stop.is_cancelled() {
                std::thread::sleep(Duration::from_millis(10));
            }
            for &status in statuses {
                let mut socket = loop {
                    if stop.is_cancelled() {
                        return;
                    }
                    if let Ok((s, _)) = listener.accept() {
                        break s;
                    }
                    std::thread::sleep(Duration::from_millis(2))
                };
                socket.set_nonblocking(false).unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(4)))
                    .unwrap();
                let mut buf = Vec::new();
                while !buf.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    socket.read_exact(&mut byte).unwrap();
                    buf.push(byte[0]);
                    assert!(buf.len() < 8192);
                }
                let header = String::from_utf8(buf).unwrap().to_lowercase();
                let size = header
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length: "))
                    .unwrap_or("0")
                    .parse::<usize>()
                    .unwrap();
                socket.read_exact(&mut vec![0; size]).unwrap();
                calls.fetch_add(1, Ordering::SeqCst);
                if status == 202 {
                    std::thread::sleep(Duration::from_millis(200))
                }
                let body = if status == 201 {
                    assert!(header.starts_with("post /token "));
                    r#"{"access_token":"new","refresh_token":"rotated","expires_in":3600,"account_id":"mock-account"}"#
                } else {
                    assert!(header.starts_with("get /models?client_version=0.177.1 "));
                    assert!(
                        header.contains("chatgpt-account-id: mock-account")
                            && header.contains("authorization: bearer ")
                    );
                    if status == 304 {
                        assert!(header.contains("if-none-match: \"v1\""))
                    }
                    if matches!(status, 200 | 202) {
                        DATA
                    } else {
                        ""
                    }
                };
                let status = if status == 202 { 200 } else { status };
                write!(socket,"HTTP/1.1 {status} Result\r\nContent-Type: application/json\r\nContent-Length: {}\r\nETag: \"v1\"\r\nLocation: /redirect\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            }
        });
        Self {
            root,
            cancel,
            oauth,
            count,
            server: Some(server),
        }
    }
    async fn list(&self, force: bool) -> ResultOf<Response> {
        discover(self.root.path(), &self.oauth, force, &self.cancel).await
    }
    fn path(&self) -> PathBuf {
        file(self.root.path(), "group")
    }
    fn calls(&self) -> usize {
        self.count.load(Ordering::SeqCst)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.cancel.cancel();
        if !std::thread::panicking() {
            self.server.take().unwrap().join().unwrap()
        }
    }
}
#[tokio::test]
async fn concurrent_manual_etag_ttl_corruption_stale_and_clear() {
    let f = Fixture::new(&[200, 304, 200, 200]).await;
    let (a, b) = tokio::join!(f.list(true), f.list(true));
    assert_eq!(a.unwrap().source, Source::Remote);
    assert_eq!(b.unwrap().models.len(), 3);
    assert_eq!(f.list(false).await.unwrap().source, Source::Cache);
    assert_eq!(f.calls(), 1);
    assert_eq!(f.list(true).await.unwrap().models.len(), 3);
    let bytes = std::fs::read_to_string(f.path()).unwrap();
    for secret in [
        "mock-account",
        "mock-access",
        "mock-refresh",
        "ignored-secret",
        "secret-hidden",
    ] {
        assert!(!bytes.contains(secret))
    }
    let mut snapshot: Snapshot = serde_json::from_str(&bytes).unwrap();
    snapshot.fetched_at -= DAY;
    write(&f.path(), &snapshot).unwrap();
    assert_eq!(f.list(false).await.unwrap().source, Source::Remote);
    std::fs::write(f.path(), "bad").unwrap();
    assert_eq!(f.list(false).await.unwrap().source, Source::Remote);
    assert_eq!(
        cached_model(f.root.path(), &f.oauth, "gpt-6.3-astra")
            .await
            .unwrap()
            .context_window,
        Some(333333)
    );
    let stale = f.list(true).await.unwrap();
    assert!(stale.stale && stale.fetched_at.is_some() && stale.source == Source::Cache);
    assert!(read(&f.path(), "other-account").is_none());
    clear(f.root.path(), "group");
    assert!(!f.path().exists());
}
#[tokio::test]
async fn authorization_denial_never_falls_back_or_follows_redirect() {
    for (statuses, code) in [
        (&[401, 201, 401][..], "subscription_login_required"),
        (&[403][..], "subscription_forbidden"),
        (&[302][..], "subscription_redirect_denied"),
    ] {
        let f = Fixture::new(statuses).await;
        assert_eq!(f.list(true).await.unwrap_err().code, code);
        assert_eq!(f.calls(), statuses.len());
        assert!(!f.path().exists())
    }
    let f = Fixture::new(&[401, 201, 200]).await;
    assert_eq!(f.list(true).await.unwrap().source, Source::Remote);
    assert_eq!(f.calls(), 3);
}
#[tokio::test]
async fn offline_only_builtin_and_rate_limit_backoff() {
    let f = Fixture::new(&[]).await;
    let fallback = f.list(true).await.unwrap();
    assert_eq!(fallback.source, Source::Builtin);
    assert!(fallback.stale && fallback.models.iter().any(|m| m["id"] == "gpt-6.3-astra"));
    let f = Fixture::new(&[429]).await;
    assert_eq!(
        f.list(true).await.unwrap_err().code,
        "subscription_rate_limited"
    );
    assert_eq!(f.list(true).await.unwrap_err().code, "subscription_backoff");
    assert_eq!(f.calls(), 1);
}

#[tokio::test]
async fn vault_swap_during_request_cannot_repopulate_a_cleared_directory() {
    let f = Fixture::new(&[200, 202]).await;
    assert!(f.list(true).await.is_ok());
    let switch = async {
        while f.calls() < 2 {
            tokio::time::sleep(Duration::from_millis(2)).await
        }
        f.oauth.helper.set(&f.oauth.key,&json!({"access":"other","accountId":"different","expires":now_ms().unwrap()+3600000}).to_string(),&f.cancel).await.unwrap();
        clear(f.root.path(), "group");
    };
    let (reply, ()) = tokio::join!(f.list(true), async {
        tokio::time::timeout(Duration::from_secs(3), switch)
            .await
            .unwrap()
    });
    assert_eq!(reply.unwrap_err().code, "model_credential_changed");
    assert!(!f.path().exists());
}

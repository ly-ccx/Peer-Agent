use super::*;
use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
// Cargo places test executables in either <profile>/deps or
// <profile>/build/<package>/<hash>/out. Examples stay at the profile root.
pub(super) fn vault_fixture() -> std::path::PathBuf {
    let exe = std::env::current_exe().unwrap();
    let profile = exe
        .ancestors()
        .find(|path| path.ends_with("deps") || path.ends_with("build"))
        .and_then(Path::parent)
        .expect("Cargo test profile directory");
    let fixture = profile
        .join("examples")
        .join(format!("vault-fixture{}", std::env::consts::EXE_SUFFIX));
    assert!(
        fixture.is_file(),
        "Build vault-fixture at {}",
        fixture.display()
    );
    fixture
}

struct ServerGuard(Arc<AtomicBool>, Option<std::thread::JoinHandle<()>>);
impl Drop for ServerGuard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
        if let Some(thread) = self.1.take() {
            let result = thread.join();
            if !std::thread::panicking() {
                result.unwrap();
            }
        }
    }
}
#[tokio::test]
async fn separate_native_owners_reserve_once_before_sending_the_same_refresh_token() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path();
    std::fs::write(home.join(".native-cli-fixture"), "isolated").unwrap();
    std::fs::write(home.join(".synthetic-vault-key"), [17u8; 32]).unwrap();
    let config = json!({"version":2,"channels":[{"id":"group","authMethod":"oauth_chatgpt","oauthAccountId":"account","oauthConfigured":true}],"models":[{"id":"group::model","groupId":"group","model":"gpt-5.6-luna"}]});
    std::fs::write(home.join("llm-providers.json"), config.to_string()).unwrap();
    let selected = json!({"modelProviderId":"group::model"});
    let helper_path = vault_fixture();
    let make_helper = || HelperClient::new(&helper_path, home, Duration::from_secs(10)).unwrap();
    let cancel = CancellationToken::new();
    let key = "model/group/oauth-tokens";
    make_helper().set(key,&json!({"access":"old","refresh":"one-use-refresh","expires":1,"accountId":"account","opaque":{"preserved":true}}).to_string(),&cancel).await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    std::fs::write(
        home.join(".native-model-oauth-fixture.json"),
        json!({"modelBaseUrl":base,"tokenUrl":format!("{base}/token")}).to_string(),
    )
    .unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let captured = count.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let ended = stop.clone();
    let server = std::thread::spawn(move || {
        while !ended.load(Ordering::Acquire) {
            let (mut socket, _) = match listener.accept() {
                Ok(value) => value,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(2));
                    continue;
                }
                Err(e) => panic!("{e}"),
            };
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            socket
                .set_write_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut header = vec![];
            let mut b = [0];
            while !header.ends_with(b"\r\n\r\n") {
                socket.read_exact(&mut b).unwrap();
                header.push(b[0]);
                assert!(header.len() < 16384);
            }
            let header = String::from_utf8(header).unwrap();
            let size = header
                .lines()
                .find_map(|l| {
                    l.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|v| v.trim().parse::<usize>().unwrap())
                })
                .unwrap();
            assert!(size < 16384);
            let mut body = vec![0; size];
            socket.read_exact(&mut body).unwrap();
            assert!(
                String::from_utf8(body)
                    .unwrap()
                    .contains("refresh_token=one-use-refresh")
            );
            captured.fetch_add(1, Ordering::AcqRel);
            let body=json!({"access_token":"new","refresh_token":"rotated","expires_in":3600,"account_id":"account"}).to_string();
            write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        }
    });
    let guard = ServerGuard(stop.clone(), Some(server));
    let left = ModelOAuth::load_with_helper(
        home,
        key,
        "oauth_chatgpt",
        ModelBinding::new(home, &config, &selected).unwrap(),
        make_helper(),
        &cancel,
    )
    .await
    .unwrap();
    let right = ModelOAuth::load_with_helper(
        home,
        key,
        "oauth_chatgpt",
        ModelBinding::new(home, &config, &selected).unwrap(),
        make_helper(),
        &cancel,
    )
    .await
    .unwrap();
    let original = make_helper()
        .get_snapshot(key, &cancel)
        .await
        .unwrap()
        .revision;
    for force in [false, true] {
        assert_eq!(
            left.access_inner(&cancel, force).await.err().unwrap().code,
            "model_directory_isolation_required"
        );
    }
    assert_eq!(
        left.prepare_manual_chat(&cancel, "trial", &|_| false)
            .await
            .err()
            .unwrap()
            .code,
        "model_oauth_admission_changed"
    );
    assert_eq!(
        make_helper()
            .get_snapshot(key, &cancel)
            .await
            .unwrap()
            .revision,
        original
    );
    assert_eq!(count.load(Ordering::Acquire), 0);
    // Two distinct fresh foreground grants may race, but the original token
    // can only reach the pinned service once.
    let (a, b) = tokio::join!(
        left.prepare_manual_chat(&cancel, "left", &|_| true),
        right.prepare_manual_chat(&cancel, "right", &|_| true)
    );
    drop(guard);
    assert_eq!(usize::from(a.is_ok()) + usize::from(b.is_ok()), 1);
    assert_eq!(count.load(Ordering::Acquire), 1);
    let winner = if a.is_ok() { &left } else { &right };
    assert!(winner.access(&cancel).await.is_ok());
    assert_eq!(
        std::fs::read_to_string(home.join("llm-providers.json")).unwrap(),
        config.to_string()
    );
    let stored = make_helper().get_snapshot(key, &cancel).await.unwrap();
    let value: Value = serde_json::from_str(stored.secret.unwrap().expose()).unwrap();
    assert_eq!(value["access"], "new");
    assert_eq!(value["opaque"], json!({"preserved":true}));
    assert!(value.get("peerModelRefresh").is_none());
}

#[tokio::test]
async fn read_usage_access_surfaces_oauth_refresh_pending_and_preserves_vault_marker() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path();
    std::fs::write(home.join(".native-cli-fixture"), "isolated").unwrap();
    std::fs::write(home.join(".synthetic-vault-key"), [19u8; 32]).unwrap();
    let config = json!({
        "version": 2,
        "channels": [{"id": "grok", "authMethod": "oauth_grok", "oauthConfigured": true}],
        "models": [{"id": "grok::default", "groupId": "grok", "model": "grok-4"}]
    });
    std::fs::write(home.join("llm-providers.json"), config.to_string()).unwrap();
    let selected = json!({"modelProviderId": "grok::default"});
    let binding = ModelBinding::new(home, &config, &selected).unwrap();
    let helper = HelperClient::new(&vault_fixture(), home, Duration::from_secs(10)).unwrap();
    let cancel = CancellationToken::new();
    let key = "model/grok/oauth-tokens";
    let pending = json!({
        "provider": "grok",
        "access": "stale-access",
        "refresh": "stale-refresh",
        "scope": "api:access",
        "expires": 9_999_999_999_000u64,
        "peerModelRefresh": {
            "schemaVersion": 1,
            "attemptId": "11111111-1111-4111-8111-111111111111",
            "authMethod": "oauth_grok",
            "phase": "in_flight",
            "createdAt": 1_700_000_000_000u64
        }
    });
    helper
        .set(key, &pending.to_string(), &cancel)
        .await
        .unwrap();
    let vault_before = std::fs::read(home.join("credentials.vault.json")).unwrap();

    let result = read_usage_access_with_helper(&helper, key, "oauth_grok", &binding, &cancel).await;
    assert_eq!(result.err(), Some("oauth_refresh_pending"));

    let mut reordered = config.clone();
    reordered["channels"][0]
        .as_object_mut()
        .unwrap()
        .sort_keys();
    reordered["models"][0].as_object_mut().unwrap().sort_keys();
    std::fs::write(home.join("llm-providers.json"), reordered.to_string()).unwrap();
    assert_eq!(
        read_usage_access_with_helper(&helper, key, "oauth_grok", &binding, &cancel)
            .await
            .err(),
        Some("oauth_refresh_pending")
    );
    reordered["channels"][0]["authMethod"] = json!("api_key");
    std::fs::write(home.join("llm-providers.json"), reordered.to_string()).unwrap();
    assert_eq!(
        read_usage_access_with_helper(&helper, key, "oauth_grok", &binding, &cancel)
            .await
            .err(),
        Some("account_changed")
    );

    // Strictly preserve the unresolved peerModelRefresh CAS marker untouched.
    assert_eq!(
        std::fs::read(home.join("credentials.vault.json")).unwrap(),
        vault_before
    );
    let stored = helper.get_snapshot(key, &cancel).await.unwrap();
    let raw: Value = serde_json::from_str(stored.secret.unwrap().expose()).unwrap();
    assert_eq!(raw["peerModelRefresh"]["phase"], "in_flight");
}

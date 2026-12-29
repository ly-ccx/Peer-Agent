use super::*;
use crate::project_host::wake_tests;
use peer_runtime::credentials::HelperClient;
use tokio::{
    io::AsyncReadExt,
    net::TcpListener,
    time::{sleep, timeout},
};

fn state(root: &Path, id: &str) -> (String, i64, Option<String>, Option<String>, i64) {
    rusqlite::Connection::open(root.join(peer_store::matter::MATTER_DATABASE)).unwrap()
        .query_row("SELECT state,retryable,failure_stage,failure_cause_code,lease_generation FROM turn_attempts WHERE input_id=? AND superseded_by_attempt_id IS NULL",
            [id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).unwrap()
}

async fn accepted(listener: &TcpListener, root: &Path) -> (tokio::net::TcpStream, String, String) {
    let (mut stream, _) = timeout(Duration::from_secs(8), listener.accept())
        .await
        .unwrap_or_else(|_| panic!("no request, attempt {:?}", state(root, "fresh")))
        .unwrap();
    let mut reader = BufReader::new(&mut stream);
    let mut headers = String::new();
    let mut size = None;
    loop {
        let mut line = String::new();
        assert_ne!(reader.read_line(&mut line).await.unwrap(), 0);
        if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
            size = Some(n.trim().parse::<usize>().unwrap());
        }
        if line == "\r\n" {
            break;
        }
        headers += &line.to_lowercase();
    }
    let mut body = vec![0u8; size.unwrap()];
    reader.read_exact(&mut body).await.unwrap();
    (stream, headers, String::from_utf8(body).unwrap())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn original_foreground_lease_refreshes_once_then_uses_the_same_account() {
    foreground(Case::Success).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn lost_refresh_response_is_not_sent_again() {
    foreground(Case::Lost).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_different_returned_account_never_reaches_the_model() {
    foreground(Case::Other).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn concurrent_account_edit_wins_over_late_refresh() {
    foreground(Case::Concurrent).await;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Case {
    Success,
    Lost,
    Other,
    Concurrent,
}

async fn foreground(case: Case) {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    let ws_dir = tempfile::tempdir().unwrap();
    let config = json!({"version":2,"channels":[{"id":"chat","name":"Test","provider":"openai",
        "channelId":"openai","authMethod":"oauth_chatgpt","oauthConfigured":true,"oauthAccountId":"fixture",
        "oauthExpires":1,"baseUrl":"https://service.invalid"}],
        "models":[{"id":"entry","groupId":"chat","model":"gpt-5.6-luna","enabled":true,"isDefault":true,"maxOutputTokens":16384}]});
    fs::write(root.join("llm-providers.json"), config.to_string()).unwrap();
    fs::write(root.join(".native-cli-fixture"), "isolated").unwrap();
    fs::write(root.join(".synthetic-vault-key"), [21u8; 32]).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    fs::write(
        root.join(".native-model-oauth-fixture.json"),
        json!({"modelBaseUrl":base,"tokenUrl":format!("{base}/token")}).to_string(),
    )
    .unwrap();
    let vault = HelperClient::for_home(root).unwrap();
    let stop = CancellationToken::new();
    let key = "model/chat/oauth-tokens";
    vault.set(key,&json!({"access":"fixture-old","refresh":"only-once","expires":1,"accountId":"fixture"}).to_string(),&stop).await.unwrap();
    let engine = wake_tests::start_engine(root, None);
    let mut c = negotiated(&engine).await;
    let host = engine.project_host.host();
    let (entry, profile) = host.bind_workspace(ws_dir.path(), Some("test")).unwrap();
    let ws = entry.workspace_id;
    let logical = host.logical_main(&profile).unwrap();
    let bot = wake_tests::register_scoped(&engine.project_host, &ws);
    wake_tests::schedule(&engine, &[&ws]);
    let params = json!({"workspaceId":ws,"registrationId":bot,"conversationId":logical,
        "inputId":"fresh","surface":"desktop","text":"test question"});
    assert!(peer_protocol::delivery_receipt::valid_input(&params));
    let receipt = c.request("project.bot.submitInput", params.clone()).await;
    assert_eq!(receipt["result"]["ok"], true, "{receipt}");
    let (mut token, headers, body) = accepted(&listener, root).await;
    assert!(headers.starts_with("post /token "));
    assert!(body.contains("grant_type=refresh_token") && body.contains("refresh_token=only-once"));
    if case == Case::Concurrent {
        vault.set(key, &json!({"access":"newer","refresh":"some-other-grant","expires":1,"accountId":"fixture"}).to_string(), &stop).await.unwrap();
    }
    if case != Case::Lost {
        let account = if case == Case::Other {
            "other"
        } else {
            "fixture"
        };
        let json=json!({"access_token":"fixture-new","refresh_token":"rotated","expires_in":3600,"account_id":account}).to_string();
        token.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",json.len(),json).as_bytes()).await.unwrap();
    }
    drop(token);
    if case == Case::Success {
        let (mut model, h, b) = accepted(&listener, root).await;
        assert!(
            h.contains("authorization: bearer fixture-new")
                && h.contains("chatgpt-account-id: fixture")
        );
        assert!(b.contains("test question"));
        let packets: Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../packages/protocol/contracts/native-cli/model-streams.json"
        )))
        .unwrap();
        let stream = packets["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["wire"] == "openai-responses" && v["kind"] == "text")
            .unwrap()["stream"]
            .as_str()
            .unwrap();
        model.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",stream.len(),stream).as_bytes()).await.unwrap();
        drop(model);
    }
    timeout(Duration::from_secs(8), async {
        while matches!(
            state(root, "fresh").0.as_str(),
            "queued" | "preparing" | "running"
        ) {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let result = state(root, "fresh");
    let saved = vault.get_snapshot(key, &stop).await.unwrap();
    let actual: Value = serde_json::from_str(saved.secret.as_ref().unwrap().expose()).unwrap();
    if case == Case::Success {
        assert_eq!(result.0, "answered");
        assert_eq!(actual["access"], "fixture-new");
    } else {
        assert_eq!(
            result,
            (
                "failed".into(),
                0,
                Some("oauth".into()),
                Some("OAUTH_FAILED".into()),
                1
            )
        );
        assert_eq!(actual["accountId"], "fixture");
        if case == Case::Concurrent {
            assert_eq!(actual["access"], "newer");
            assert!(actual.get("peerModelRefresh").is_none());
        } else {
            assert_eq!(actual["access"], "fixture-old");
            assert_eq!(actual["peerModelRefresh"]["phase"], "in_flight");
        }
    }
    let after = saved.revision;
    let _ = c.request("project.bot.submitInput", params).await;
    assert!(
        timeout(Duration::from_millis(200), listener.accept())
            .await
            .is_err()
    );
    assert_eq!(
        vault.get_snapshot(key, &stop).await.unwrap().revision,
        after
    );
    assert_eq!(cold(&engine).1, config);
    engine.shutdown_and_drain().await;
}

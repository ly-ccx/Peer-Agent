use super::*;
use peer_contract::registry::*;
use peer_runtime::credentials::HelperClient;
use tokio::{io::AsyncReadExt, net::TcpListener};

async fn respond(listener: &TcpListener, prefix: &str, body: Value) {
    let (mut socket, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
        .await
        .unwrap()
        .unwrap();
    let mut buf = BufReader::new(&mut socket);
    let mut request = String::new();
    buf.read_line(&mut request).await.unwrap();
    assert!(request.starts_with(prefix));
    let mut len = 0;
    loop {
        let mut line = String::new();
        assert_ne!(buf.read_line(&mut line).await.unwrap(), 0);
        if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
            len = n.trim().parse::<usize>().unwrap();
        }
        if line == "\r\n" {
            break;
        }
    }
    let mut form = vec![0; len];
    buf.read_exact(&mut form).await.unwrap();
    if prefix == "POST /token " {
        assert!(
            String::from_utf8(form)
                .unwrap()
                .contains("device_code=private-test-device")
        );
    }
    let body = body.to_string();
    socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).as_bytes()).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn device_login_requires_the_original_verified_subject_and_current_revision() {
    let mut doc = configured();
    doc["channels"][1]
        .as_object_mut()
        .unwrap()
        .remove("oauthAccountId");
    let (home, engine, mut client) = open(&doc).await;
    let original = cold(&engine);
    let root = home.path();
    fs::write(root.join(".native-cli-fixture"), "isolated").unwrap();
    fs::write(root.join(".synthetic-vault-key"), [27u8; 32]).unwrap();
    let helper = HelperClient::for_home(root).unwrap();
    let stop = CancellationToken::new();
    let key = "model/group-1/oauth-tokens";
    let mut old = expired_device_account();
    helper.set(key, &old.to_string(), &stop).await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    fs::write(
        root.join(".native-model-login-fixture.json"),
        json!({
            "deviceUrl":format!("http://{addr}/device"),"tokenUrl":format!("http://{addr}/token"),
            "userinfoUrl":format!("http://{addr}/profile"),"waitMs":5000
        })
        .to_string(),
    )
    .unwrap();
    let _ = client.read().await;
    let view = client.request(PROVIDER_DIRECTORY_READ, json!({})).await;
    let req = json!({"id":"entry-1-0","groupId":"group-1","expected":view["result"]["conditions"]["entry-1-0"]["complete"]});
    assert!(req["expected"].is_string());
    // A missing original identity cannot be inferred from the channel or from the new grant.
    assert!(
        client
            .request(CLASSIC_LLM_OAUTH_START, req.clone())
            .await
            .get("error")
            .is_some()
    );
    old["userId"] = json!("original-subject");
    helper.set(key, &old.to_string(), &stop).await.unwrap();
    for case in ["cancel", "changed", "missing", "conflict", "same"] {
        let mut rev = helper.get_snapshot(key, &stop).await.unwrap().revision;
        let (r, _) = tokio::join!(
            client.request(CLASSIC_LLM_OAUTH_START, req.clone()),
            respond(
                &listener,
                "POST /device ",
                json!({"device_code":"private-test-device","user_code":"PAIR-TEST","verification_uri":"https://accounts.x.ai/verify","expires_in":30,"interval":1})
            )
        );
        let session = &r["result"]["sessionId"];
        assert!(session.is_string(), "{}", r["error"]);
        assert_eq!(r["result"]["flow"], "device");
        assert!(r["result"]["expiresAt"].as_str().is_some());
        assert_login_prompt(&client, &r["result"]);
        let events = client.events;
        assert_eq!(r["result"]["userCode"], "PAIR-TEST");
        assert!(!r.to_string().contains("private-test-device"));
        if case == "cancel" {
            assert_eq!(
                client
                    .request(CLASSIC_LLM_OAUTH_CANCEL, json!({"sessionId":session}))
                    .await["result"]["success"],
                true
            );
            assert_login_cancelled(&mut client, session).await;
        } else {
            if case == "conflict" {
                helper.set(key, &old.to_string(), &stop).await.unwrap();
                rev = helper.get_snapshot(key, &stop).await.unwrap().revision;
            }
            let profile = match case {
                "changed" => json!({"sub":"different"}),
                "missing" => json!({"email":"same@example.invalid"}),
                _ => json!({"sub":"original-subject"}),
            };
            let serve = async {
                respond(&listener,"POST /token ",json!({"access_token":"synthetic-login-access","refresh_token":"synthetic-login-refresh","token_type":"Bearer","scope":"openid api:access","expires_in":3600})).await;
                respond(&listener, "GET /profile ", profile).await;
            };
            let (event, _) = tokio::join!(receive_terminal(&mut client, session), serve);
            if case == "same" {
                assert_eq!(
                    event["method"], LLM_OAUTH_COMPLETED,
                    "{}",
                    event["params"]["code"]
                );
                let view = client.request(PROVIDER_DIRECTORY_READ, json!({})).await;
                assert_eq!(event["params"]["providerId"], "entry-1-0");
                assert_eq!(event["params"]["provider"]["apiKeyConfigured"], true);
                assert_eq!(
                    event["params"]["provider"]["oauthStatus"]["status"],
                    "connected"
                );
                // Relogin preserves configured rows and cannot import a remote catalog.
                assert!(event["params"]["models"].is_null());
                assert_eq!(client.events, events + 1);
                assert!(!view.to_string().contains("synthetic-login-"));
                let item = view["result"]["providers"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|p| p["id"] == "entry-1-0")
                    .unwrap();
                assert_eq!(item["oauthStatus"]["status"], "connected");
                assert_eq!(item["model"], "same-0");
            } else {
                assert_eq!(event["method"], LLM_OAUTH_FAILED);
                assert_eq!(
                    event["params"]["code"],
                    match case {
                        "changed" => "model_oauth_account_changed",
                        "conflict" => "model_credential_changed",
                        _ => "model_oauth_account_required",
                    }
                );
            }
        }
        assert_eq!(
            helper.get_snapshot(key, &stop).await.unwrap().revision != rev,
            case == "same"
        );
        assert_eq!(cold(&engine), original);
    }
    engine.shutdown_and_drain().await;
}

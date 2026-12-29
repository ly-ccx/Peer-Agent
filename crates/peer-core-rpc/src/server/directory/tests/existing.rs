use super::*;

pub(super) fn configured() -> Value {
    // Two subscriptions, five API channels and a repeated slug. No real
    // addresses, secrets, identifiers or user config are needed.
    let mut channels = vec![];
    let mut models = vec![];
    for (i, count) in [1, 1, 2, 1, 2, 2, 2].into_iter().enumerate() {
        let id = format!("group-{i}");
        let mut ch = json!({"id":id,"groupId":id,"name":format!("Channel {i}"),
            "channelId":"openai-compatible","provider":"openai","baseUrl":"https://service.invalid/v1",
            "authMethod":"api_key","apiKeyConfigured":true,"enabled":true,"extra":{"retain":true}});
        if i < 2 {
            ch["authMethod"] = json!(if i == 0 {
                "oauth_chatgpt"
            } else {
                "oauth_grok"
            });
            ch["channelId"] = json!(if i == 0 { "openai" } else { "grok" });
            ch["oauthAccountId"] = json!("fictional-original");
            ch["oauthConfigured"] = json!(true);
            ch["oauthExpires"] = json!(1);
            ch["apiKeyConfigured"] = json!(false);
        }
        channels.push(ch);
        for j in 0..count {
            models.push(
                json!({"id":format!("entry-{i}-{j}"),"groupId":id,"model":format!("same-{j}"),
                 "enabled":true,"isDefault":i==2 && j==0}),
            );
        }
    }
    json!({"version":2,"channels":channels,"models":models,"retain":[1,2,3]})
}

fn expired_device_account() -> Value {
    let registration: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../packages/protocol/contracts/native-cli/model-oauth-registry.json"
    )))
    .unwrap();
    let descriptor = registration["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["authMethod"] == "oauth_grok")
        .unwrap();
    json!({"provider":"grok","access":"old","refresh":"fixture","expires":1,
        "issuer":descriptor["issuer"],"clientId":descriptor["clientId"],"scope":"openid api:access"})
}

fn expired_browser_account() -> Value {
    json!({"access":"old","refresh":"fixture","expires":1,"accountId":"fictional-original"})
}

// A channel hint alone cannot establish the login status. Exercise the
// existing-account controls with two actual expired synthetic vault entries.
pub(super) async fn seed_joint_subscriptions(root: &std::path::Path) {
    use peer_runtime::credentials::HelperClient;
    fs::write(root.join(".native-cli-fixture"), "isolated").unwrap();
    fs::write(root.join(".synthetic-vault-key"), [19u8; 32]).unwrap();
    let helper = HelperClient::for_home(root).unwrap();
    let stop = CancellationToken::new();
    let mut device = expired_device_account();
    device["userId"] = json!("original-subject");
    for (index, value) in [expired_browser_account(), device].into_iter().enumerate() {
        let key = format!("model/group-{index}/oauth-tokens");
        helper.set(&key, &value.to_string(), &stop).await.unwrap();
    }
}

async fn open(doc: &Value) -> (tempfile::TempDir, Arc<CoreEngine>, Client) {
    let home = tempfile::tempdir().unwrap();
    fs::write(home.path().join("llm-providers.json"), doc.to_string()).unwrap();
    let engine = CoreEngine::new(
        CoreServerConfig::new("test", home.path().to_owned()),
        CancellationToken::new(),
        None,
    )
    .unwrap();
    let a = negotiated(&engine).await;
    (home, engine, a)
}

#[tokio::test]
async fn configured_directory_single_row_default_budget_and_cold_readback() {
    let original = configured();
    let (home, engine, mut a) = open(&original).await;
    let v = a.read().await;
    assert_eq!(v["actions"], json!(["rename", "addModel", "removeRow"]));
    assert_eq!(v["groups"].as_array().unwrap().len(), 7);
    let r = a
        .edit(
            &v,
            &v["groups"][6]["rows"][0]["conditions"]["complete"],
            json!({"action":"removeRow"}),
        )
        .await;
    assert_eq!(r["status"], "committed", "{r}");
    let mut expected = original.clone();
    expected["models"].as_array_mut().unwrap().remove(9);
    assert_eq!(cold(&engine).1, expected);
    let v = a.read().await;
    let changed = a
        .edit(
            &v,
            &v["groups"][6]["conditions"]["complete"],
            json!({"action":"addModel","model":"added"}),
        )
        .await;
    assert_eq!(changed["status"], "committed", "{changed}");
    let after = cold(&engine).1;
    assert_eq!(after["models"][10]["groupId"], "group-6");
    assert_eq!(after["models"][10]["model"], "added");
    expected["models"]
        .as_array_mut()
        .unwrap()
        .push(after["models"][10].clone());
    assert_eq!(after, expected);
    let v = a.read().await;
    let r = a
        .edit(
            &v,
            &v["groups"][0]["conditions"]["rename"],
            json!({"action":"rename","name":"Renamed"}),
        )
        .await;
    assert_eq!(r["status"], "committed", "{r}");
    expected["channels"][0]["name"] = json!("Renamed");
    assert_eq!(cold(&engine).1, expected);
    let selection = a
        .request("classic.llm.providers.readForEdit", json!({}))
        .await;
    let entries = selection["result"]["providers"]
        .as_array()
        .expect("provider list");
    assert_eq!(entries.len(), 11);
    assert_ne!(entries[0]["oauthStatus"]["status"], "connected");
    let arg = json!({"id":"entry-6-1","groupId":"group-6","expected":selection["result"]["conditions"]["entry-6-1"]["complete"]});
    let r = a.request("classic.llm.providers.select", arg.clone()).await;
    assert!(r.get("result").is_some(), "{r}");
    expected["models"][2]["isDefault"] = json!(false);
    expected["models"][9]["isDefault"] = json!(true);
    assert_eq!(cold(&engine).1, expected);
    let budget = json!({"groupId":"group-6","revision":cold(&engine).0,"config":{"monthlyLimitUsd":"41","resetTimezone":"UTC"}});
    let r = a
        .request("classic.usage.saveChannelBudget", budget.clone())
        .await;
    assert!(r.get("result").is_some(), "{r}");
    expected["channels"][6]["spendBudget"] = budget["config"].clone();
    assert_eq!(cold(&engine).1, expected);
    assert!(
        a.request("classic.usage.saveChannelBudget", budget)
            .await
            .get("error")
            .is_some()
    );
    assert!(
        a.request("classic.llm.providers.select", arg)
            .await
            .get("error")
            .is_some()
    );
    assert_eq!(cold(&engine).1, expected);
    assert_eq!(a.events, 5);
    engine.shutdown_and_drain().await;
    let reopened = CoreEngine::new(
        CoreServerConfig::new("test", home.path().to_owned()),
        CancellationToken::new(),
        None,
    )
    .unwrap();
    assert_eq!(cold(&reopened).1, expected);
    reopened.shutdown_and_drain().await;
}

#[tokio::test]
async fn unsupported_actions_stale_revisions_and_unnegotiated_clients_stop() {
    let mut doc = configured();
    let (home, engine, mut a) = open(&doc).await;
    for (target, change) in [
        ("default", json!({"action":"removeRow"})),
        ("channel", json!({"action":"removeGroup"})),
        (
            "address",
            json!({"action":"address","baseUrl":"https://other.invalid/v1"}),
        ),
        ("channel", json!({"action":"addModel","model":"same-0"})),
    ] {
        let v = a.read().await;
        let g = &v["groups"][2];
        let key = match target {
            "address" => &g["conditions"]["address"],
            "default" => &g["rows"][0]["conditions"]["complete"],
            _ => &g["conditions"]["complete"],
        };
        let r = a.edit(&v, key, change).await;
        assert_eq!(r["status"], "rejected", "{r}");
        assert_eq!(cold(&engine).1, doc);
    }
    let v = a.read().await;
    let key = &v["groups"][0]["conditions"]["rename"];
    let mut other = Client::new(&engine).await;
    let r = other
        .edit(&v, key, json!({"action":"rename","name":"other"}))
        .await;
    assert_eq!(r["status"], "rejected");
    assert_eq!(cold(&engine).1, doc);
    doc["channels"][0]["extra"] = json!({"outside":true});
    fs::write(home.path().join("llm-providers.json"), doc.to_string()).unwrap();
    let r = a
        .edit(&v, key, json!({"action":"rename","name":"late"}))
        .await;
    assert_eq!(r["status"], "rejected");
    assert_eq!(cold(&engine).1, doc);
    engine.shutdown_and_drain().await;
}

fn assert_login_prompt(c: &Client, started: &Value) {
    let matches = c
        .login_events
        .iter()
        .filter(|e| {
            e["method"] == peer_contract::registry::LLM_OAUTH_PROMPT
                && e["params"]["sessionId"] == started["sessionId"]
        })
        .collect::<Vec<_>>();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0]["params"], *started);
    assert!(!matches[0].to_string().contains("private-test-device"));
}

async fn assert_login_cancelled(c: &mut Client, session: &Value) {
    use peer_contract::registry::LLM_OAUTH_FAILED;
    let matches =
        |e: &Value| e["method"] == LLM_OAUTH_FAILED && e["params"]["sessionId"] == *session;
    let event = match c.login_events.iter().find(|e| matches(e)) {
        Some(e) => e.clone(),
        None => receive_terminal(c, session).await,
    };
    assert!(matches(&event));
    assert_eq!(event["params"]["code"], "CANCELLED");
}

async fn receive_terminal(c: &mut Client, session: &Value) -> Value {
    use peer_contract::registry::{LLM_OAUTH_COMPLETED, LLM_OAUTH_FAILED};
    tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            let mut line = String::new();
            assert_ne!(c.reader.read_line(&mut line).await.unwrap(), 0);
            let v: Value = serde_json::from_str(&line).unwrap();
            assert!(!line.contains("synthetic-login-"));
            if v["params"]["sessionId"] == *session
                && matches!(
                    v["method"].as_str(),
                    Some(LLM_OAUTH_COMPLETED | LLM_OAUTH_FAILED)
                )
            {
                return v;
            }
        }
    })
    .await
    .expect("terminal sign-in event")
}

async fn callback(started: &Value) {
    use tokio::{io::AsyncReadExt, net::TcpStream};
    let auth = url::Url::parse(started["authorizationUrl"].as_str().unwrap()).unwrap();
    assert_eq!(auth.host_str(), Some("127.0.0.1"));
    let query: HashMap<_, _> = auth.query_pairs().into_owned().collect();
    assert_eq!(query["code_challenge_method"], "S256");
    let redirect = url::Url::parse(&query["redirect_uri"]).unwrap();
    let port = redirect.port().unwrap();
    let mut browser = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    browser.write_all(format!("GET {}?code=fixture&state={} HTTP/1.1\r\nHost: localhost:{port}\r\nConnection: close\r\n\r\n",
        redirect.path(),query["state"]).as_bytes()).await.unwrap();
    let mut reply = String::new();
    browser.read_to_string(&mut reply).await.unwrap();
    assert!(reply.starts_with("HTTP/1.1 200 OK"));
    assert!(reply.contains("text/html; charset=utf-8") && reply.contains("<!doctype html>"));
    assert!(reply.contains("Response received") && reply.contains("请返回 Peer Agent"));
    assert!(!reply.contains("Authorization Complete") && !reply.contains("授权已完成"));
    assert!(!reply.contains("code=fixture") && !reply.contains(&query["state"]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn relogin_is_scoped_to_the_selected_account_prompt_and_revision() {
    use peer_contract::registry::*;
    use peer_runtime::credentials::HelperClient;
    use tokio::net::TcpListener;
    let doc = configured();
    let (home, engine, mut a) = open(&doc).await;
    let original = cold(&engine);
    let root = home.path();
    fs::write(root.join(".native-cli-fixture"), "isolated").unwrap();
    fs::write(root.join(".synthetic-vault-key"), [19u8; 32]).unwrap();
    let helper = HelperClient::for_home(root).unwrap();
    let key = "model/group-0/oauth-tokens";
    let stop = CancellationToken::new();
    let old = expired_browser_account().to_string();
    helper.set(key, &old, &stop).await.unwrap();
    let revision = helper.get_snapshot(key, &stop).await.unwrap().revision;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    fs::write(
        root.join(".native-model-login-fixture.json"),
        json!({
            "authorizationUrl":format!("http://{addr}/authorize"),
            "tokenUrl":format!("http://{addr}/token"),"callbackPort":0,"waitMs":5000
        })
        .to_string(),
    )
    .unwrap();
    let _ = a.read().await;
    let view = a.request(PROVIDER_DIRECTORY_READ, json!({})).await;
    assert_eq!(
        view["result"]["providers"][0]["oauthStatus"]["status"],
        "expired"
    );
    let req = json!({"id":"entry-0-0","groupId":"group-0","expected":view["result"]["conditions"]["entry-0-0"]["complete"]});
    let mut other = Client::new(&engine).await;
    assert!(
        other
            .request(CLASSIC_LLM_OAUTH_START, req.clone())
            .await
            .get("error")
            .is_some()
    );
    for bad in [
        json!({"id":"entry-0-0"}),
        json!({"id":"entry-0-0","groupId":"group-0","expected":"old"}),
        json!({"id":"entry-0-0","groupId":"group-1","expected":req["expected"]}),
    ] {
        assert!(
            a.request(CLASSIC_LLM_OAUTH_START, bad)
                .await
                .get("error")
                .is_some()
        );
    }
    let start = a.request(CLASSIC_LLM_OAUTH_START, req.clone()).await;
    assert!(
        start["result"]["sessionId"].is_string(),
        "{}",
        start["error"]
    );
    let id = json!({"sessionId":start["result"]["sessionId"]});
    assert_eq!(start["result"]["flow"], "pkce");
    assert_login_prompt(&a, &start["result"]);
    let url = url::Url::parse(start["result"]["authorizationUrl"].as_str().unwrap()).unwrap();
    let redirect = url
        .query_pairs()
        .find(|(k, _)| k == "redirect_uri")
        .unwrap()
        .1;
    let port = url::Url::parse(&redirect).unwrap().port().unwrap();
    assert!(std::net::TcpListener::bind(("127.0.0.1", port)).is_err());
    assert!(other.request(CLASSIC_LLM_OAUTH_PENDING, json!({})).await["result"].is_null());
    assert_eq!(
        other.request(CLASSIC_LLM_OAUTH_CANCEL, id.clone()).await["result"]["success"],
        false
    );
    assert_eq!(
        a.request(CLASSIC_LLM_OAUTH_PENDING, json!({})).await["result"]["sessionId"],
        id["sessionId"]
    );
    assert_eq!(
        a.request(CLASSIC_LLM_OAUTH_START, req.clone()).await["error"]["message"],
        "OAUTH_IN_PROGRESS"
    );
    assert_eq!(
        a.request(CLASSIC_LLM_OAUTH_CANCEL, id.clone()).await["result"]["success"],
        true
    );
    drop(
        std::net::TcpListener::bind(("127.0.0.1", port))
            .expect("cancel must release the callback port"),
    );
    assert_login_cancelled(&mut a, &id["sessionId"]).await;
    assert_eq!(
        helper.get_snapshot(key, &stop).await.unwrap().revision,
        revision
    );

    for (account, conflict) in [
        ("different", false),
        ("fictional-original", false),
        ("fictional-original", true),
    ] {
        let r = a.request(CLASSIC_LLM_OAUTH_START, req.clone()).await;
        assert!(r["result"]["sessionId"].is_string(), "{}", r["error"]);
        let s = &r["result"];
        assert_login_prompt(&a, s);
        let events = a.events;
        if conflict {
            helper.set(key, &old, &stop).await.unwrap();
        }
        let original_revision = helper.get_snapshot(key, &stop).await.unwrap().revision;
        let serve = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = BufReader::new(&mut socket);
            let mut len = None;
            loop {
                let mut line = String::new();
                assert_ne!(buf.read_line(&mut line).await.unwrap(), 0);
                if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                    len = Some(n.trim().parse::<usize>().unwrap());
                }
                if line == "\r\n" {
                    break;
                }
            }
            let mut form = vec![0; len.unwrap()];
            tokio::io::AsyncReadExt::read_exact(&mut buf, &mut form)
                .await
                .unwrap();
            let form = url::form_urlencoded::parse(&form)
                .into_owned()
                .collect::<HashMap<_, _>>();
            assert_eq!(form["grant_type"], "authorization_code");
            assert_eq!(form["code"], "fixture");
            assert!(!form["code_verifier"].is_empty());
            let body=json!({"access_token":"synthetic-login-access","refresh_token":"synthetic-login-refresh",
                "account_id":account,"expires_in":3600,"token_type":"Bearer"}).to_string();
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).as_bytes()).await.unwrap();
        };
        callback(s).await;
        let (event, _) = tokio::join!(receive_terminal(&mut a, &s["sessionId"]), serve);
        let actual = helper.get_snapshot(key, &stop).await.unwrap().revision;
        if account == "different" || conflict {
            assert_eq!(event["method"], LLM_OAUTH_FAILED);
            assert_eq!(
                event["params"]["code"],
                if conflict {
                    "model_credential_changed"
                } else {
                    "model_oauth_account_changed"
                }
            );
            assert_eq!(actual, original_revision);
        } else {
            assert_eq!(event["method"], LLM_OAUTH_COMPLETED);
            assert_eq!(
                event["params"]["provider"]["oauthStatus"]["status"],
                "connected"
            );
            assert_ne!(actual, original_revision);
            assert_eq!(event["params"]["provider"]["apiKeyConfigured"], true);
            assert_eq!(event["params"]["providerId"], "entry-0-0");
            let read = a.request(PROVIDER_DIRECTORY_READ, json!({})).await;
            assert_eq!(a.events, events + 1);
            assert!(!read.to_string().contains("synthetic-login-"));
            assert_eq!(
                read["result"]["providers"][0]["oauthStatus"]["status"],
                "connected"
            );
        }
        assert_eq!(cold(&engine), original);
    }
    engine.shutdown_and_drain().await;
}

async fn negotiated(engine: &Arc<CoreEngine>) -> Client {
    let mut a = Client::new(engine).await;
    assert_eq!(a.read().await["access"], "readOnly");
    // Stand in for successful bundle negotiation on the test duplex stream.
    // The real read must still create the owner itself and verify each target.
    {
        let mut clients = engine.hub.clients.lock().unwrap();
        assert_eq!(clients.len(), 1);
        let slot = clients.values_mut().next().unwrap();
        slot.scoped_input = true;
        slot.receipt_query = true;
    }
    a
}
mod foreground;
mod device;
mod retry;

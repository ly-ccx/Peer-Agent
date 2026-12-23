#![forbid(unsafe_code)]

use bytes::Bytes;
use http::{Request, Response, StatusCode, header};
use http_body_util::{BodyExt, Full, StreamBody, combinators::UnsyncBoxBody};
use hyper::{
    body::{Frame, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use peer_protocol::{
    UsageAmounts, bot_bus,
    memory::{MemoryScopeKey, MemorySourceOrigin},
    runtime_manifest::RuntimePermissionLevel,
};
use peer_runtime::{
    CancellationToken,
    control_mcp::{
        ControlAuditEvent, ControlCall, ControlError, ControlHttpMount, ControlResult, ControlTool,
        ExternalMemorySource, MailScope, McpScopeSpec, MemoryMatch, PeerControlHost,
        PeerControlMcpServer,
    },
    gateway_bridge::{
        GatewayAuditEvent, GatewayLeaseSpec, GatewayObserver, GatewayProtocol, GatewayUsageEvent,
        GrantIdentity, LoopbackGatewayBridge, SessionLaunchGrant, UpstreamKeyVault,
        UsageObservations, UsageSource, VaultUnavailable,
    },
    manifest::ManifestCatalog,
};
use reqwest::Client;
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    future,
    process::Command,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::Notify,
    time::{sleep, timeout},
};
use zeroize::Zeroizing;

const KEY: &str = "sk-peer-real-key-fixture-9b8c7a6512";
const MODEL: &str = "allowed-model";
const AT: &str = "2026-12-07T00:00:00.000Z";
const CHAT_PATH: &str = "/v1/chat/completions";

#[derive(Default)]
struct Observations {
    audit: Mutex<Vec<Value>>,
    usage: Mutex<Vec<GatewayUsageEvent>>,
}

impl GatewayObserver for Observations {
    fn audit(&self, event: GatewayAuditEvent<'_>) {
        self.audit.lock().unwrap().push(json!(event));
    }
    fn usage(&self, event: GatewayUsageEvent) {
        self.usage.lock().unwrap().push(event);
    }
}

struct Vault;

#[async_trait::async_trait]
impl UpstreamKeyVault for Vault {
    async fn upstream_key(
        &self,
        provider: &str,
        _: &CancellationToken,
    ) -> Result<Option<Zeroizing<String>>, VaultUnavailable> {
        match provider {
            "provider" => Ok(Some(Zeroizing::new(KEY.into()))),
            _ => Err(VaultUnavailable),
        }
    }
}

type TestBody = UnsyncBoxBody<Bytes, Infallible>;

#[derive(Default)]
struct UpstreamState {
    request_received: Notify,
    authenticated: Mutex<Vec<bool>>,
    hits: Mutex<Vec<String>>,
}

struct Upstream {
    root: reqwest::Url,
    state: Arc<UpstreamState>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Upstream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Upstream {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = format!("http://{}/vendor/v1", listener.local_addr().unwrap())
            .parse()
            .unwrap();
        let state = Arc::new(UpstreamState::default());
        let task = tokio::spawn({
            let state = state.clone();
            async move {
                while let Ok((socket, _)) = listener.accept().await {
                    let state = state.clone();
                    tokio::spawn(async move {
                        let service =
                            service_fn(move |request| upstream_reply(state.clone(), request));
                        let _ = http1::Builder::new()
                            .serve_connection(TokioIo::new(socket), service)
                            .await;
                    });
                }
            }
        });
        Self { root, state, task }
    }
}

async fn upstream_reply(
    state: Arc<UpstreamState>,
    request: Request<Incoming>,
) -> Result<Response<TestBody>, Infallible> {
    let (parts, body) = request.into_parts();
    let path = parts
        .uri
        .path()
        .strip_prefix("/vendor/v1/")
        .unwrap()
        .to_owned();
    let anthropic = path == "messages";
    let expected = format!("Bearer {KEY}");
    let authenticated = if anthropic {
        parts
            .headers
            .get("x-api-key")
            .is_some_and(|value| value == KEY)
            && !parts.headers.contains_key(header::AUTHORIZATION)
            && parts.headers["anthropic-version"] == "2023-06-01"
    } else {
        parts
            .headers
            .get(header::AUTHORIZATION)
            .is_some_and(|value| value == expected.as_str())
            && !parts.headers.contains_key("x-api-key")
    };
    state.authenticated.lock().unwrap().push(authenticated);
    state.hits.lock().unwrap().push(path.clone());
    let bytes = body.collect().await.unwrap().to_bytes();
    let req: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let behavior = req["fixture"].as_str().unwrap_or_default();
    let payload = match path.as_str() {
        "models" => json!({"object":"list","data":[{"id":MODEL},{"id":"private-model"}]}),
        "chat/completions" => {
            json!({"id":"chat_result","usage":{"prompt_tokens":7,"completion_tokens":3},"choices":[]})
        }
        "responses" => {
            json!({"id":"response_result","usage":{"input_tokens":11,"output_tokens":5}})
        }
        "messages" => {
            json!({"id":"message_result","usage":{"input_tokens":9,"output_tokens":4,"cache_read_input_tokens":2}})
        }
        _ => unreachable!(),
    };
    let mut builder = Response::builder().header("x-fake-upstream-secret", KEY);
    let response = match behavior {
        "error" => builder
            .status(422)
            .body(Full::new(Bytes::from(json!({"error":KEY}).to_string())).boxed_unsync()),
        "redirect" => builder
            .status(307)
            .header(header::LOCATION, "/not-allowed")
            .body(Full::new(Bytes::from_static(b"redirect")).boxed_unsync()),
        "reflect-json" => {
            // Decode-time scan must catch the key even when raw byte matching cannot.
            let escaped = KEY.replacen('s', r"\u0073", 1);
            builder
                .header(header::CONTENT_TYPE, "application/json")
                .body(
                    Full::new(Bytes::from(format!(r#"{{"reflected":"{escaped}"}}"#)))
                        .boxed_unsync(),
                )
        }
        "wait-headers" => {
            state.request_received.notify_one();
            sleep(Duration::from_secs(2)).await;
            builder.body(Full::new(Bytes::new()).boxed_unsync())
        }
        _ if req["stream"] == true => {
            assert!(
                anthropic
                    || path != "chat/completions"
                    || req["stream_options"]["include_usage"] == true
            );
            let events = if behavior == "reflect-sse" {
                vec![
                    format!("data: {{\"reflected\":\"{}", &KEY[..12]),
                    format!("{}\"}}\n\n", &KEY[12..]),
                ]
            } else if anthropic {
                vec![
                    "event: message_start\r\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"message_stream\",\"usage\":{\"input_tokens\":9,\"output_tokens\":1,\"cache_read_input_tokens\":2}}}\r\n\r\n".into(),
                    "event: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":4}}\n\n".into(),
                    "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".into(),
                ]
            } else if path == "responses" {
                vec![format!(
                    "event: response.completed\ndata: {}\n\n",
                    json!({"type":"response.completed","response":payload})
                )]
            } else {
                vec![format!("data: {payload}\n\n"), "data: [DONE]\n\n".into()]
            };
            let wait_body = behavior == "wait-body";
            let stream = futures_util::stream::unfold(
                (events.into_iter(), 0),
                move |(mut events, i)| async move {
                    let event = events.next()?;
                    if i != 0 {
                        sleep(if wait_body {
                            Duration::from_secs(2)
                        } else {
                            Duration::from_millis(8)
                        })
                        .await;
                    }
                    Some((Ok(Frame::data(Bytes::from(event))), (events, i + 1)))
                },
            );
            builder
                .header(header::CONTENT_TYPE, "text/event-stream")
                .body(StreamBody::new(stream).boxed_unsync())
        }
        _ => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            builder.body(Full::new(Bytes::from(payload.to_string())).boxed_unsync())
        }
    };
    Ok(response.unwrap())
}

fn identity(lease: &str) -> GrantIdentity {
    GrantIdentity {
        lease_id: lease.into(),
        run_id: "run".into(),
        attempt_id: "attempt".into(),
        instance_id: "external".into(),
    }
}

fn issue(
    bridge: &LoopbackGatewayBridge,
    upstream: &Upstream,
    lease: &str,
    protocol: GatewayProtocol,
    burst: u32,
    ttl: Duration,
) -> SessionLaunchGrant {
    bridge
        .issue_grant(GatewayLeaseSpec {
            identity: identity(lease),
            allowed_models: [MODEL.into()].into(),
            protocol,
            upstream_api_root: upstream.root.clone(),
            provider_id: "provider".into(),
            ttl,
            burst,
            requests_per_minute: 1,
        })
        .unwrap()
}

fn client() -> Client {
    Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap()
}

fn grant_token(grant: &SessionLaunchGrant) -> String {
    grant
        .build_child_env()
        .into_iter()
        .find(|(name, _)| name.ends_with("API_KEY"))
        .unwrap()
        .1
}

fn post(
    client: &Client,
    bridge: &LoopbackGatewayBridge,
    grant: &SessionLaunchGrant,
    path: &str,
    payload: Value,
) -> reqwest::RequestBuilder {
    client
        .post(format!("http://{}{path}", bridge.local_addr()))
        .bearer_auth(grant_token(grant))
        .json(&payload)
}

async fn body_without_key(response: reqwest::Response, status: StatusCode) -> String {
    assert_eq!(response.status(), status);
    assert!(
        response
            .headers()
            .values()
            .all(|v| !v.to_str().unwrap_or_default().contains(KEY))
    );
    let body = response.text().await.unwrap();
    assert!(!body.contains(KEY));
    body
}

#[test]
fn child_environment_probe() {
    if std::env::var_os("PEER_GATEWAY_TEST_PROBE").is_some() {
        for (name, value) in std::env::vars() {
            println!("{name}={value}");
        }
    }
}

#[tokio::test]
async fn gateway_real_tcp_protocols_and_zero_plaintext_audit() {
    let upstream = Upstream::start().await;
    let observations = Arc::new(Observations::default());
    let bridge = LoopbackGatewayBridge::bind(Arc::new(Vault), observations.clone())
        .await
        .unwrap();
    assert_eq!(bridge.local_addr().ip().to_string(), "127.0.0.1");
    let openai = issue(
        &bridge,
        &upstream,
        "openai",
        GatewayProtocol::OpenAiCompatible,
        16,
        Duration::from_secs(20),
    );
    let anthropic = issue(
        &bridge,
        &upstream,
        "anthropic",
        GatewayProtocol::AnthropicCompatible,
        16,
        Duration::from_secs(20),
    );
    assert_ne!(grant_token(&openai), grant_token(&anthropic));
    for (grant, env_keys, base) in [
        (
            &openai,
            vec!["OPENAI_BASE_URL", "OPENAI_API_KEY"],
            format!("http://{}/v1", bridge.local_addr()),
        ),
        (
            &anthropic,
            vec![
                "ANTHROPIC_BASE_URL",
                "ANTHROPIC_AUTH_TOKEN",
                "ANTHROPIC_API_KEY",
            ],
            format!("http://{}", bridge.local_addr()),
        ),
    ] {
        let env = grant.build_child_env();
        assert_eq!(
            env.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(),
            env_keys
        );
        assert_eq!(env[0].1, base);
        for (_, value) in &env[1..] {
            use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
            assert_eq!(URL_SAFE_NO_PAD.decode(value).unwrap().len(), 32);
            assert!(!value.contains(KEY));
        }
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "child_environment_probe", "--nocapture"])
            .env("ANTHROPIC_API_KEY", KEY)
            .env("OPENAI_API_KEY", KEY)
            .env("UNRECOGNIZED_VAULT_ALIAS", KEY);
        grant.apply_child_env(&mut command);
        command.env("PEER_GATEWAY_TEST_PROBE", "1");
        assert!(
            command
                .get_args()
                .all(|arg| !arg.to_string_lossy().contains(KEY))
        );
        let output = command.output().unwrap();
        assert!(output.status.success());
        let env_dump = String::from_utf8(output.stdout).unwrap();
        assert!(!env_dump.contains(KEY));
        assert!(!env_dump.contains("UNRECOGNIZED_VAULT_ALIAS"));
        assert!(env_dump.contains(&grant_token(grant)));
        assert!(!String::from_utf8_lossy(&output.stderr).contains(KEY));
    }
    let client = client();
    let cases = [
        (&openai, CHAT_PATH, "chat_result", "chat_result", 7, 3),
        (
            &openai,
            "/v1/responses",
            "response_result",
            "response_result",
            11,
            5,
        ),
        (
            &anthropic,
            "/v1/messages",
            "message_result",
            "message_stream",
            9,
            4,
        ),
    ];
    for (grant, path, json_id, stream_id, prompt, completion) in cases {
        for (stream, id) in [(false, json_id), (true, stream_id)] {
            let url = format!("http://{}{path}", bridge.local_addr());
            let request = client
                .post(url)
                .json(&json!({"model":MODEL,"stream":stream}));
            let request = if path == "/v1/messages" && !stream {
                request.header("x-api-key", grant_token(grant))
            } else {
                request.bearer_auth(grant_token(grant))
            };
            let body = body_without_key(request.send().await.unwrap(), StatusCode::OK).await;
            assert!(body.contains(id));
            assert_eq!(
                body.starts_with("data:") || body.starts_with("event:"),
                stream
            );
            let usage = observations.usage.lock().unwrap();
            let event = usage.last().unwrap();
            assert_eq!(event.request_id, id);
            assert_eq!(
                (event.prompt_tokens, event.completion_tokens),
                (prompt, completion)
            );
            assert_eq!(
                event.amounts.cache_read_tokens,
                if path == "/v1/messages" { 2 } else { 0 }
            );
        }
    }

    let models = client
        .get(format!("http://{}/v1/models", bridge.local_addr()))
        .bearer_auth(grant_token(&openai))
        .send()
        .await
        .unwrap();
    let models: Value =
        serde_json::from_str(&body_without_key(models, StatusCode::OK).await).unwrap();
    assert_eq!(models["data"], json!([{"id":MODEL}]));
    for (behavior, status) in [
        ("error", StatusCode::UNPROCESSABLE_ENTITY),
        ("redirect", StatusCode::BAD_GATEWAY),
        ("reflect-json", StatusCode::BAD_GATEWAY),
    ] {
        let denied = post(
            &client,
            &bridge,
            &openai,
            CHAT_PATH,
            json!({"model":MODEL,"fixture":behavior}),
        )
        .send()
        .await
        .unwrap();
        body_without_key(denied, status).await;
    }
    let reflected = post(
        &client,
        &bridge,
        &openai,
        CHAT_PATH,
        json!({"model":MODEL,"fixture":"reflect-sse","stream":true}),
    )
    .send()
    .await;
    if let Ok(mut response) = reflected {
        assert!(!response.headers().contains_key("x-fake-upstream-secret"));
        assert!(response.chunk().await.is_err());
    }
    assert_eq!(observations.usage.lock().unwrap().len(), 6);
    let direct = observations.usage.lock().unwrap().last().unwrap().clone();
    let mut driver = direct.clone();
    driver.source = UsageSource::ExternalDriver;
    driver.amounts.cache_read_tokens = 0;
    for (first, second) in [(&direct, &driver), (&driver, &direct)] {
        let mut usage = UsageObservations::new(direct.identity.clone());
        assert!(usage.deduplicate_usage_observation(first).unwrap());
        assert!(!usage.deduplicate_usage_observation(second).unwrap());
        assert_eq!(usage.snapshot().turn_total.provider_request_count, 1);
        assert_eq!(usage.snapshot().turn_total.amounts, direct.amounts);
    }
    let audit = observations.audit.lock().unwrap();
    assert_eq!(
        audit
            .iter()
            .filter(|v| v["kind"] == "upstream_secret_blocked")
            .count(),
        2
    );
    assert!(!json!(&*audit).to_string().contains(KEY));
    assert!(
        upstream
            .state
            .authenticated
            .lock()
            .unwrap()
            .iter()
            .copied()
            .all(|valid| valid)
    );
}

#[tokio::test]
async fn gateway_denies_bad_scope_and_revocation_interrupts_both_waiting_and_streaming_requests() {
    let upstream = Upstream::start().await;
    let observations = Arc::new(Observations::default());
    let bridge = LoopbackGatewayBridge::bind(Arc::new(Vault), observations.clone())
        .await
        .unwrap();
    let bridge = Arc::new(bridge);
    let client = client();
    let openai = issue(
        &bridge,
        &upstream,
        "limited",
        GatewayProtocol::OpenAiCompatible,
        2,
        Duration::from_secs(20),
    );
    let unknown = client
        .post(format!("http://{}{CHAT_PATH}", bridge.local_addr()))
        .bearer_auth("wrong")
        .json(&json!({"model":MODEL}))
        .send()
        .await
        .unwrap();
    body_without_key(unknown, StatusCode::UNAUTHORIZED).await;
    let wrong_protocol = post(
        &client,
        &bridge,
        &openai,
        "/v1/messages",
        json!({"model":MODEL}),
    )
    .send()
    .await
    .unwrap();
    body_without_key(wrong_protocol, StatusCode::NOT_FOUND).await;
    let foreign_site = post(&client, &bridge, &openai, CHAT_PATH, json!({"model":MODEL}))
        .header(header::ORIGIN, "https://other.invalid")
        .send()
        .await
        .unwrap();
    body_without_key(foreign_site, StatusCode::FORBIDDEN).await;
    let denied = post(
        &client,
        &bridge,
        &openai,
        CHAT_PATH,
        json!({"model":"outside-scope"}),
    )
    .send()
    .await
    .unwrap();
    body_without_key(denied, StatusCode::FORBIDDEN).await;
    let malformed = post(&client, &bridge, &openai, CHAT_PATH, json!({"model":5}))
        .send()
        .await
        .unwrap();
    body_without_key(malformed, StatusCode::BAD_REQUEST).await;
    let throttled = post(&client, &bridge, &openai, CHAT_PATH, json!({"model":MODEL}))
        .send()
        .await
        .unwrap();
    body_without_key(throttled, StatusCode::TOO_MANY_REQUESTS).await;
    assert!(upstream.state.hits.lock().unwrap().is_empty());

    let to_expire = issue(
        &bridge,
        &upstream,
        "expire",
        GatewayProtocol::AnthropicCompatible,
        1,
        Duration::from_millis(12),
    );
    sleep(Duration::from_millis(25)).await;
    let expired = post(
        &client,
        &bridge,
        &to_expire,
        "/v1/messages",
        json!({"model":MODEL}),
    )
    .send()
    .await
    .unwrap();
    body_without_key(expired, StatusCode::FORBIDDEN).await;
    let missing_key = bridge
        .issue_grant(GatewayLeaseSpec {
            identity: identity("missing-key"),
            allowed_models: [MODEL.into()].into(),
            protocol: GatewayProtocol::OpenAiCompatible,
            upstream_api_root: upstream.root.clone(),
            provider_id: "missing".into(),
            ttl: Duration::from_secs(20),
            burst: 1,
            requests_per_minute: 1,
        })
        .unwrap();
    let unavailable = post(
        &client,
        &bridge,
        &missing_key,
        CHAT_PATH,
        json!({"model":MODEL}),
    )
    .send()
    .await
    .unwrap();
    body_without_key(unavailable, StatusCode::BAD_GATEWAY).await;

    let waiting = issue(
        &bridge,
        &upstream,
        "waiting",
        GatewayProtocol::OpenAiCompatible,
        1,
        Duration::from_secs(20),
    );
    let waiting_response = tokio::spawn(
        post(
            &client,
            &bridge,
            &waiting,
            CHAT_PATH,
            json!({"model":MODEL,"fixture":"wait-headers"}),
        )
        .send(),
    );
    timeout(
        Duration::from_secs(1),
        upstream.state.request_received.notified(),
    )
    .await
    .unwrap();
    assert!(bridge.revoke_lease("waiting"));
    let stopped = timeout(Duration::from_millis(500), waiting_response)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    body_without_key(stopped, StatusCode::FORBIDDEN).await;

    let streaming = issue(
        &bridge,
        &upstream,
        "stream",
        GatewayProtocol::AnthropicCompatible,
        3,
        Duration::from_secs(20),
    );
    let mut response = post(
        &client,
        &bridge,
        &streaming,
        "/v1/messages",
        json!({"model":MODEL,"fixture":"wait-body","stream":true}),
    )
    .send()
    .await
    .unwrap();
    let initial = response.chunk().await.unwrap().unwrap();
    let initial = std::str::from_utf8(&initial).unwrap();
    assert!(initial.contains("message_start"));
    assert!(!initial.contains(KEY));
    assert!(bridge.revoke_lease("stream"));
    assert!(
        timeout(Duration::from_millis(500), response.chunk())
            .await
            .unwrap()
            .is_err()
    );
    assert!(observations.usage.lock().unwrap().is_empty());
    let after = post(
        &client,
        &bridge,
        &streaming,
        "/v1/messages",
        json!({"model":MODEL}),
    )
    .send()
    .await
    .unwrap();
    body_without_key(after, StatusCode::UNAUTHORIZED).await;
    let audit = json!(&*observations.audit.lock().unwrap());
    assert!(!audit.to_string().contains(KEY));
    for kind in [
        "unauthorized",
        "unsupported_route",
        "model_denied",
        "invalid_request",
        "rate_limited",
        "revoked_or_expired",
        "vault_unavailable",
    ] {
        assert!(
            audit
                .as_array()
                .unwrap()
                .iter()
                .any(|event| event["kind"] == kind),
            "{kind}"
        );
    }
}

#[tokio::test]
async fn gateway_and_driver_observations_settle_one_real_ledger_row_in_either_order() {
    let upstream = Upstream::start().await;
    let recorded = Arc::new(Observations::default());
    let bridge = LoopbackGatewayBridge::bind(Arc::new(Vault), recorded.clone())
        .await
        .unwrap();
    let grant = issue(
        &bridge,
        &upstream,
        "ledger",
        GatewayProtocol::OpenAiCompatible,
        2,
        Duration::from_secs(20),
    );
    let upstream_response = post(
        &client(),
        &bridge,
        &grant,
        CHAT_PATH,
        json!({"model":MODEL}),
    )
    .send()
    .await
    .unwrap();
    let driver_response: Value =
        serde_json::from_str(&body_without_key(upstream_response, StatusCode::OK).await).unwrap();
    let prompt = driver_response["usage"]["prompt_tokens"].as_u64().unwrap();
    let completion = driver_response["usage"]["completion_tokens"]
        .as_u64()
        .unwrap();
    let driver = GatewayUsageEvent {
        identity: grant.identity().clone(),
        request_id: driver_response["id"].as_str().unwrap().into(),
        model: MODEL.into(),
        prompt_tokens: prompt,
        completion_tokens: completion,
        amounts: UsageAmounts {
            input_tokens: prompt,
            output_tokens: completion,
            total_tokens: prompt + completion,
            ..UsageAmounts::default()
        },
        source: UsageSource::ExternalDriver,
    };
    let gateway = recorded.usage.lock().unwrap().first().unwrap().clone();
    use sha2::{Digest, Sha256};
    let expected = format!(
        "{:x}",
        Sha256::digest(b"run|attempt|chat_result|allowed-model|7|3")
    );
    assert_eq!(gateway.usage_dedup_key(), expected);
    assert_eq!(driver.usage_dedup_key(), expected);
    for (first, replay) in [(&gateway, &driver), (&driver, &gateway)] {
        let storage = tempfile::tempdir().unwrap();
        let conversations = storage.path().join("conversations");
        std::fs::create_dir(&conversations).unwrap();
        std::fs::write(conversations.join("index.jsonl"), b"{\"id\":\"chat\"}\n").unwrap();
        let mut ingress = UsageObservations::new(grant.identity().clone());
        assert!(ingress.deduplicate_usage_observation(first).unwrap());
        assert!(!ingress.deduplicate_usage_observation(replay).unwrap());
        let mut mismatch = replay.clone();
        mismatch.completion_tokens += 1;
        mismatch.amounts.output_tokens += 1;
        assert_eq!(
            ingress.deduplicate_usage_observation(&mismatch),
            Err("gateway_usage_conflict")
        );
        let usage = ingress.snapshot().turn_total;
        assert_eq!(usage.provider_request_count, 1);
        let data = json!({"id":"run-attempt","at":AT});
        for _ in 0..2 {
            let result = peer_store::ConversationStore::new(storage.path())
                .record_runtime_turn_usage("chat", &usage, &data, None)
                .unwrap()
                .unwrap();
            assert_eq!(result["ledgerRow"]["totalTokens"], 10);
            assert_eq!(result["pending"], true);
        }
        let rows = pending::pending_rows(storage.path());
        assert_eq!(rows.lines().count(), 1);
        let row: Value = serde_json::from_str(&rows).unwrap();
        assert_eq!(row["providerRequestCount"], 1);
    }
}

#[derive(Default)]
struct ControlHost {
    audit: Mutex<Vec<Value>>,
    calls: Mutex<Vec<ControlCall>>,
    pending: Notify,
}

#[async_trait::async_trait]
impl PeerControlHost for ControlHost {
    async fn dispatch(
        &self,
        scope: &McpScopeSpec,
        call: ControlCall,
        cancel: &CancellationToken,
    ) -> Result<ControlResult, ControlError> {
        assert_eq!(
            (
                &*scope.bot_id,
                &*scope.workspace_id,
                &*scope.run_id,
                &*scope.attempt_id
            ),
            ("bot", "workspace", "run", "try")
        );
        assert!(!cancel.is_cancelled());
        if matches!(&call, ControlCall::MemoryRead { query, .. } if query == "wait") {
            self.pending.notify_one();
            future::pending::<()>().await;
        }
        let answer = match &call {
            ControlCall::MemoryProposal { .. } => Ok(ControlResult::PendingMemoryReview {
                proposal_id: "candidate".into(),
            }),
            ControlCall::MemoryRead { scope, query } => {
                Ok(ControlResult::Memory(vec![MemoryMatch {
                    scope: if query == "wrong-host-scope" {
                        MemoryScopeKey::global()
                    } else {
                        scope.clone()
                    },
                    id: "mem1".into(),
                    text: "admitted projection".into(),
                }]))
            }
            ControlCall::BrowserUse { .. } | ControlCall::RoutineManage { .. } => {
                Err(ControlError::ApprovalRequired)
            }
            ControlCall::MatterRead {
                matter_id,
                report_offset,
                spec_offset,
                include_report,
                include_spec,
                ..
            } if matter_id == "#5" => Ok(ControlResult::HostResult(json!({"output":{
                "ok":true,"reportOffset":report_offset,"specOffset":spec_offset,
                "includeReport":include_report,"includeSpec":include_spec
            }}))),
            ControlCall::MatterRead { .. } => Ok(ControlResult::HostResult(
                json!({"output":{"ok":false,"code":"NOT_FOUND"},"evidenceRef":"tool-result://mcp-fixture"}),
            )),
            _ => Ok(ControlResult::HostResult(json!({"receipt":"host-owned"}))),
        };
        self.calls.lock().unwrap().push(call);
        answer
    }

    fn audit(&self, event: ControlAuditEvent<'_>) {
        self.audit.lock().unwrap().push(json!(event));
    }
}

fn scope(allowed: &[ControlTool]) -> McpScopeSpec {
    McpScopeSpec {
        group_principal: None,
        bot_id: "bot".into(),
        workspace_id: "workspace".into(),
        run_id: "run".into(),
        attempt_id: "try".into(),
        instance_id: "engine".into(),
        role: peer_runtime::harness::HarnessRole::Direct,
        matter_id: Some("matter".into()),
        session_id: None,
        spec_path: None,
        report_target_path: None,
        allowed_tools: allowed.iter().copied().collect(),
        permission_tier: RuntimePermissionLevel::Ask,
        allow_global_memory: false,
        mail: Some(MailScope {
            allowed_recipients: ["recipient".into()].into(),
            parent_delivery_id: None,
            hop_count: 0,
            max_hops: 3,
        }),
    }
}

fn mcp_host(spec: McpScopeSpec, host: Arc<ControlHost>) -> PeerControlMcpServer {
    PeerControlMcpServer::mount(ManifestCatalog::get("codex").unwrap(), spec, host).unwrap()
}

fn http_rpc(client: &Client, http: &ControlHttpMount, payload: Value) -> reqwest::RequestBuilder {
    client
        .post(http.endpoint())
        .bearer_auth(http.bearer_token())
        .header(header::ACCEPT, "application/json, text/event-stream")
        .json(&payload)
}

fn rpc(method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","id":17,"method":method,"params":params})
}

async fn exchange(client: &Client, http: &ControlHttpMount, method: &str, params: Value) -> Value {
    http_rpc(client, http, rpc(method, params))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap()
}

async fn initialize(client: &Client, http: &ControlHttpMount) {
    let result = exchange(client, http, "initialize", json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}})).await;
    assert_eq!(result["result"]["protocolVersion"], "2025-06-18");
    let initialized = http_rpc(
        client,
        http,
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
    )
    .send()
    .await
    .unwrap();
    assert_eq!(initialized.status(), StatusCode::ACCEPTED);
}

async fn call(client: &Client, http: &ControlHttpMount, name: &str, args: Value) -> Value {
    exchange(
        client,
        http,
        "tools/call",
        json!({"name":name,"arguments":args}),
    )
    .await
}

#[tokio::test]
async fn control_mcp_workspace_read_dispatches_valid_line_ranges_only() {
    let host = Arc::new(ControlHost::default());
    let server = mcp_host(scope(&[ControlTool::WorkspaceRead]), host.clone());
    let http = server.bind_http().await.unwrap();
    let client = client();
    initialize(&client, &http).await;

    for (args, expected_start, expected_end) in [
        (json!({"path":"data.txt","start_line":3}), Some(3), None),
        (json!({"path":"data.txt","end_line":5}), None, Some(5)),
        (
            json!({"path":"data.txt","start_line":3,"end_line":5}),
            Some(3),
            Some(5),
        ),
    ] {
        let result = call(&client, &http, "workspace_read", args).await;
        assert_eq!(
            result["result"]["structuredContent"]["receipt"],
            "host-owned"
        );
        assert!(matches!(
            host.calls.lock().unwrap().last(),
            Some(ControlCall::WorkspaceRead { path, start_line, end_line })
                if path == "data.txt" && *start_line == expected_start && *end_line == expected_end
        ));
    }
    for value in [json!(0), json!(-1), json!(1.5), json!("1"), Value::Null] {
        let result = call(
            &client,
            &http,
            "workspace_read",
            json!({"path":"data.txt","start_line":value}),
        )
        .await;
        assert_validation(&result);
    }
    let reversed = call(
        &client,
        &http,
        "workspace_read",
        json!({"path":"data.txt","start_line":5,"end_line":3}),
    )
    .await;
    assert_validation(&reversed);
    assert_eq!(host.calls.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn control_mcp_accepts_client_metadata_and_reinitialization() {
    let host = Arc::new(ControlHost::default());
    let server = mcp_host(
        scope(&[ControlTool::MatterList, ControlTool::MatterRead]),
        host.clone(),
    );
    let http = server.bind_http().await.unwrap();
    let client = client();
    let negotiated = |version| {
        let request = http_rpc(
            &client,
            &http,
            rpc(
                "initialize",
                json!({"protocolVersion":version,"_meta":{"client":"fixture"}}),
            ),
        )
        .header("MCP-Protocol-Version", "2026-07-28");
        async move {
            request
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    };
    let discover = http_rpc(&client, &http, rpc("server/discover", json!({})))
        .header("MCP-Protocol-Version", "2026-07-28")
        .send()
        .await
        .unwrap();
    assert_eq!(discover.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        negotiated("2025-11-25").await["result"]["protocolVersion"],
        "2025-06-18"
    );
    assert_eq!(
        negotiated("2025-03-26").await["result"]["protocolVersion"],
        "2025-03-26"
    );
    assert_eq!(
        exchange(
            &client,
            &http,
            "tools/list",
            json!({"_meta":{"progressToken":0}})
        )
        .await["error"]["code"],
        -32002
    );
    initialize(&client, &http).await;
    assert_eq!(
        negotiated("2025-11-25").await["result"]["protocolVersion"],
        "2025-06-18"
    );
    assert_eq!(negotiated("").await["error"]["code"], -32602);
    assert!(
        exchange(
            &client,
            &http,
            "tools/list",
            json!({"_meta":{"progressToken":0}})
        )
        .await["result"]["tools"]
            .is_array()
    );
    let stale = http_rpc(&client, &http, rpc("tools/list", json!({})))
        .header("MCP-Protocol-Version", "2025-03-26")
        .send()
        .await
        .unwrap();
    assert_eq!(stale.status(), StatusCode::BAD_REQUEST);

    for params in [
        json!({"name":"matter_list","arguments":null,"_meta":{"threadId":"codex","progressToken":1}}),
        json!({"name":"matter_list","arguments":{},"_meta":{"antigravity.google/artifacts_dir":"untrusted","progressToken":"agy:2"}}),
        json!({"name":"matter_list"}),
    ] {
        let reply = exchange(&client, &http, "tools/call", params).await;
        assert_eq!(
            reply["result"]["structuredContent"]["receipt"],
            "host-owned"
        );
    }
    for (params, diagnostic) in [
        (json!({"name":"matter_list","_meta":null}), "INVALID_META"),
        (json!({"name":"matter_list","_meta":[]}), "INVALID_META"),
        (
            json!({"name":"matter_list","_meta":{"progressToken":1.5}}),
            "INVALID_META",
        ),
        (
            json!({"name":"matter_list","_meta":{"progressToken":null}}),
            "INVALID_META",
        ),
        (
            json!({"name":"matter_list","extra":true}),
            "INVALID_ENVELOPE",
        ),
        (
            json!({"name":"matter_list","arguments":false}),
            "INVALID_ARGUMENTS",
        ),
        (
            json!({"name":"matter_list","arguments":{"_meta":{}}}),
            "INVALID_ARGUMENTS",
        ),
    ] {
        let reply = exchange(&client, &http, "tools/call", params).await;
        if diagnostic == "INVALID_ARGUMENTS" {
            assert_validation(&reply);
        } else {
            assert_eq!(reply["error"]["message"], "INVALID_ARGUMENTS");
        }
        assert_eq!(
            host.audit.lock().unwrap().last().unwrap()["code"],
            diagnostic
        );
    }
    assert_eq!(host.calls.lock().unwrap().len(), 3);
    let paged = call(
        &client,
        &http,
        "matter_read",
        json!({"matter_id":"#5","include_report":true,"include_spec":true,
            "report_offset":16382,"spec_offset":4096}),
    )
    .await;
    assert_eq!(
        paged["result"]["structuredContent"]["output"],
        json!({"ok":true,"includeReport":true,"includeSpec":true,"reportOffset":16382,"specOffset":4096})
    );
    for name in ["report_offset", "spec_offset"] {
        for value in [json!(-1), json!(1.5), json!("0"), Value::Null] {
            let mut args = json!({"matter_id":"#5","include_report":true,"include_spec":true});
            args[name] = value;
            assert_validation(&call(&client, &http, "matter_read", args).await);
        }
    }
    assert_eq!(host.calls.lock().unwrap().len(), 4);
    let failed = call(&client, &http, "matter_read", json!({"matter_id":"#4"})).await;
    let result = &failed["result"];
    assert_eq!(result["isError"], true);
    assert_eq!(
        result["structuredContent"]["evidenceRef"],
        "tool-result://mcp-fixture"
    );
    assert_eq!(
        serde_json::from_str::<Value>(result["content"][0]["text"].as_str().unwrap()).unwrap(),
        result["structuredContent"]
    );
    assert!(server.revoke_scope("run", "try"));
    assert_eq!(
        call(&client, &http, "matter_list", json!({})).await["error"]["message"],
        "SCOPE_REVOKED"
    );
}

#[tokio::test]
async fn mcp_real_http_prunes_and_rejects_scope_and_authority_injection() {
    use ControlTool::*;
    let host = Arc::new(ControlHost::default());
    let server = mcp_host(
        scope(&[
            MemoryRead,
            MemoryPropose,
            MatterUpdate,
            BrowserUse,
            RoutineManage,
        ]),
        host.clone(),
    );
    let http = server.bind_http().await.unwrap();
    let client = client();
    assert_eq!(http.local_addr().ip().to_string(), "127.0.0.1");
    assert_eq!(
        client
            .post(http.endpoint())
            .bearer_auth("wrong")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        http_rpc(&client, &http, rpc("tools/list", json!({})))
            .header(header::ORIGIN, "https://untrusted.invalid")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        client
            .get(http.endpoint())
            .bearer_auth(http.bearer_token())
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::METHOD_NOT_ALLOWED
    );
    assert_eq!(
        exchange(&client, &http, "tools/list", json!({})).await["error"]["message"],
        "INITIALIZATION_REQUIRED"
    );
    initialize(&client, &http).await;
    let listing = exchange(&client, &http, "tools/list", json!({})).await;
    let names: Vec<_> = listing["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "memory_read",
            "memory_propose",
            "matter_update",
            "routine_manage"
        ]
    );

    let read = call(
        &client,
        &http,
        "memory_read",
        json!({"domain":"project","query":"notes"}),
    )
    .await;
    assert_eq!(
        read["result"]["structuredContent"]["matches"][0]["scope"],
        "project:workspace"
    );
    let proposal = call(
        &client,
        &http,
        "memory_propose",
        json!({"domain":"project","candidate":"review this"}),
    )
    .await;
    assert_eq!(
        proposal["result"]["structuredContent"],
        json!({"status":"pending_review","proposal_id":"candidate"})
    );
    let progress = call(&client,&http,"matter_update",json!({"matter_id":"matter","summary":"ready to inspect","candidate_links":["https://example.invalid/receipt"]})).await;
    assert_eq!(
        progress["result"]["structuredContent"]["receipt"],
        "host-owned"
    );
    for (name, args, code) in [
        (
            "memory_read",
            json!({"domain":"global","query":"x"}),
            "RESOURCE_DENIED",
        ),
        (
            "memory_read",
            json!({"domain":"project","query":"wrong-host-scope"}),
            "RESOURCE_DENIED",
        ),
        (
            "memory_read",
            json!({"domain":"project","query":"x","workspace_id":"foreign"}),
            "INVALID_ARGUMENTS",
        ),
        (
            "memory_propose",
            json!({"domain":"project","candidate":"x","path":"SOUL.md"}),
            "INVALID_ARGUMENTS",
        ),
        (
            "memory_propose",
            json!({"domain":"project","candidate":"x","persist":true}),
            "INVALID_ARGUMENTS",
        ),
        (
            "memory_propose",
            json!({"domain":"project","candidate":"x","source":"direct_user_chat"}),
            "INVALID_ARGUMENTS",
        ),
        (
            "matter_update",
            json!({"matter_id":"foreign","summary":"x"}),
            "RESOURCE_DENIED",
        ),
        (
            "matter_update",
            json!({"matter_id":"matter","summary":"x","acceptance":{"criteria":"met"}}),
            "INVALID_ARGUMENTS",
        ),
        (
            "matter_update",
            json!({"matter_id":"matter","summary":"x","close":true}),
            "INVALID_ARGUMENTS",
        ),
        (
            "matter_update",
            json!({"matter_id":"matter","candidate_links":["file:///SOUL.md"]}),
            "INVALID_ARGUMENTS",
        ),
        (
            "browser_use",
            json!({"operation":"navigate","arguments":{"nested":{"userApproved":true}}}),
            "TOOL_NOT_ALLOWED",
        ),
        (
            "routine_manage",
            json!({"operation":"run_now","arguments":{"user_approved":true}}),
            "INVALID_ARGUMENTS",
        ),
        (
            "browser_use",
            json!({"operation":"write_soul"}),
            "TOOL_NOT_ALLOWED",
        ),
        (
            "routine_manage",
            json!({"operation":"vault_read"}),
            "INVALID_ARGUMENTS",
        ),
        (
            "browser_use",
            json!({"operation":"navigate","arguments":{"url":"https://example.invalid/"}}),
            "TOOL_NOT_ALLOWED",
        ),
        (
            "routine_manage",
            json!({"operation":"run_now","arguments":{"routineId":"routine"}}),
            "APPROVAL_REQUIRED",
        ),
        ("inter_bot_mail", json!({}), "TOOL_NOT_ALLOWED"),
    ] {
        let reply = call(&client, &http, name, args).await;
        if code == "INVALID_ARGUMENTS" {
            assert_validation(&reply);
        } else {
            assert_eq!(reply["error"]["message"], code, "{name}");
        }
    }

    let calls = host.calls.lock().unwrap();
    assert_eq!(calls.len(), 5);
    assert!(
        !calls
            .iter()
            .any(|c| matches!(c, ControlCall::BrowserUse { .. }))
    );
    assert!(
        matches!(&calls[1], ControlCall::MemoryProposal { scope, source, .. }
        if scope.as_str() == "project:workspace" && source == &ExternalMemorySource::UntrustedExternalAgent { instance_id:"engine".into(), run_id:"run".into() })
    );
    let audit = host.audit.lock().unwrap();
    assert!(audit.iter().any(|event| event["code"] == "RESOURCE_DENIED"));
    assert!(
        audit
            .iter()
            .any(|event| event["code"] == "INVALID_ARGUMENTS" && event["tool"] == "memory_propose")
    );
    assert!(!json!(&*audit).to_string().contains("SOUL.md"));
}

#[tokio::test]
async fn mcp_mail_bounds_and_revocation_apply_to_real_connections() {
    let host = Arc::new(ControlHost::default());
    let mut grant = scope(&[ControlTool::InterBotMail]);
    let mail = grant.mail.as_mut().unwrap();
    mail.parent_delivery_id = Some(bot_bus::new_id().unwrap());
    mail.hop_count = 3;
    let max_hop = mcp_host(grant, host.clone());
    let hop_http = max_hop.bind_http().await.unwrap();
    let client = client();
    initialize(&client, &hop_http).await;
    let args = |recipient: &str, i| json!({"recipient_bot_id":recipient,"idempotency_key":format!("mail-{i}"),"title":"hello","summary":"please review","kind":"question"});
    let at_max = call(&client, &hop_http, "inter_bot_mail", args("recipient", 0)).await;
    assert_eq!(at_max["error"]["message"], "BUS_LOOP_DETECTED");

    let server = mcp_host(
        scope(&[ControlTool::InterBotMail, ControlTool::MemoryRead]),
        host.clone(),
    );
    let http = server.bind_http().await.unwrap();
    initialize(&client, &http).await;
    let looped = call(&client, &http, "inter_bot_mail", args("bot", 0)).await;
    assert_eq!(looped["error"]["message"], "BUS_LOOP_DETECTED");
    let foreign = call(&client, &http, "inter_bot_mail", args("other", 0)).await;
    assert_eq!(foreign["error"]["message"], "RESOURCE_DENIED");
    for i in 0..10 {
        let result = call(&client, &http, "inter_bot_mail", args("recipient", i)).await;
        assert_eq!(
            result["result"]["structuredContent"]["receipt"],
            "host-owned"
        );
    }
    let capped = call(&client, &http, "inter_bot_mail", args("recipient", 10)).await;
    assert_eq!(capped["error"]["message"], "BUS_RATE_LIMITED");
    assert!(host.calls.lock().unwrap().iter().all(|call| matches!(
        call,
        ControlCall::InterBotMail {
            source: MemorySourceOrigin::InterBotMail,
            ..
        }
    )));

    assert!(!server.revoke_scope("run", "other-attempt"));
    let pending = tokio::spawn(
        http_rpc(
            &client,
            &http,
            rpc(
                "tools/call",
                json!({"name":"memory_read","arguments":{"domain":"project","query":"wait"}}),
            ),
        )
        .send(),
    );
    timeout(Duration::from_secs(1), host.pending.notified())
        .await
        .unwrap();
    let started = std::time::Instant::now();
    assert!(server.revoke_scope("run", "try"));
    assert!(server.scope_token().is_revoked());
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(1),
        "revocation took {elapsed:?}"
    );
    eprintln!("MCP scope revocation became authoritative in {elapsed:?}");
    let result: Value = timeout(Duration::from_millis(500), pending)
        .await
        .unwrap()
        .unwrap()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(result["error"]["message"], "SCOPE_REVOKED");
    let listing = exchange(&client, &http, "tools/list", json!({})).await;
    assert_eq!(listing["error"]["message"], "SCOPE_REVOKED");
    let after = call(&client, &http, "inter_bot_mail", args("recipient", 11)).await;
    assert_eq!(after["error"]["message"], "SCOPE_REVOKED");
    assert_eq!(host.calls.lock().unwrap().len(), 10);
}

#[tokio::test]
async fn mcp_stdio_uses_same_scope_and_disallows_ineligible_mounts() {
    let mut manifest = ManifestCatalog::get("codex").unwrap().clone();
    manifest.capabilities.mcp_injection = false;
    let host = Arc::new(ControlHost::default());
    assert!(
        PeerControlMcpServer::mount(&manifest, scope(&[ControlTool::MemoryRead]), host.clone())
            .is_err()
    );

    let mut spec = scope(&[ControlTool::MemoryRead, ControlTool::MemoryPropose]);
    spec.permission_tier = RuntimePermissionLevel::Readonly;
    let control = mcp_host(spec, host);
    let (engine, server) = tokio::io::duplex(16 * 1024);
    let (read, write) = tokio::io::split(server);
    let serving = tokio::spawn({
        let control = control.clone();
        async move { control.serve_stdio(BufReader::new(read), write).await }
    });
    let (read, mut write) = tokio::io::split(engine);
    let mut lines = BufReader::new(read).lines();
    for message in [
        rpc("initialize", json!({"protocolVersion":"2025-03-26"})),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        rpc("tools/list", json!({})),
    ] {
        write
            .write_all(format!("{message}\n").as_bytes())
            .await
            .unwrap();
    }
    let initialized: Value =
        serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(initialized["result"]["protocolVersion"], "2025-03-26");
    let listing: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(listing["result"]["tools"].as_array().unwrap().len(), 1);
    assert_eq!(listing["result"]["tools"][0]["name"], "memory_read");
    assert!(control.revoke_scope("run", "try"));
    write
        .write_all(format!("{}\n", rpc("tools/list", json!({}))).as_bytes())
        .await
        .unwrap();
    let denied: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(denied["error"]["message"], "SCOPE_REVOKED");
    write.shutdown().await.unwrap();
    serving.await.unwrap().unwrap();
}

#[path = "../../peer-store/tests/support/pending.rs"]
mod pending;

fn assert_validation(reply: &serde_json::Value) {
    assert!(reply.get("error").is_none(), "{reply}");
    let result = &reply["result"];
    assert_eq!(result["isError"], true);
    let detail = &result["structuredContent"];
    assert_eq!(detail["error"], "INVALID_INPUT");
    assert_eq!(detail["effect"], "not_dispatched");
    assert!(detail.get("evidenceRef").is_none());
    assert!(result["content"][0]["text"].as_str().unwrap().len() <= 500);
}

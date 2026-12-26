use super::*;
use crate::{
    gateway_bridge::{UpstreamKeyVault, VaultUnavailable},
    harness::{AdmittedCodexLaunch, CodexAppServerHarness, cli_resolve::ResolvedLaunch},
    manifest::RuntimeInstanceStore,
};
use peer_protocol::{
    LocalAccessLevel,
    runtime_harness::{RuntimeBinding, RuntimeKind},
    runtime_manifest::RuntimePermissionLevel,
};
use peer_store::NewConversation;
use std::os::unix::fs::PermissionsExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const CANARY: &str = "sk-test-canary-only-in-vault-never-in-worker";

#[test]
fn open_code_policy_only_admits_the_scoped_forwarding_tools() {
    let mut config = json!({"policies":[
        {"action":"tool.use","resource":"*","effect":"deny"},
        {"action":"mcp.use","resource":"*","effect":"deny"},
    ]});
    let original = config["policies"].as_array().unwrap().clone();
    configure_open_code_control(
        &mut config,
        "peer_control_fixture",
        &[ControlTool::WorkspaceRead].into(),
    )
    .unwrap();
    assert_eq!(
        config["permission"],
        json!({"execute":"deny","peer_control_fixture_workspace_read":"allow"})
    );
    let policies = config["policies"].as_array().unwrap();
    assert_eq!(&policies[..original.len()], original.as_slice());
    assert_eq!(
        &policies[original.len()..],
        json!([
            {"action":"mcp.use","resource":"peer_control_fixture","effect":"allow"},
            {"action":"tool.use","resource":"peer_control_fixture_workspace_read:*","effect":"allow"},
            {"action":"experimental.tool.auto","resource":"peer_control_fixture_workspace_read:*","effect":"allow"},
        ]).as_array().unwrap().as_slice(),
    );
    assert!(
        configure_open_code_control(&mut json!({}), "peer_control_fixture", &BTreeSet::new())
            .is_err()
    );
}

struct Vault;
#[async_trait::async_trait]
impl UpstreamKeyVault for Vault {
    async fn upstream_key(
        &self,
        provider: &str,
        _: &CancellationToken,
    ) -> Result<Option<zeroize::Zeroizing<String>>, VaultUnavailable> {
        assert_eq!(provider, "fixture");
        Ok(Some(zeroize::Zeroizing::new(CANARY.into())))
    }
}

async fn upstream() -> (reqwest::Url, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap())
        .parse()
        .unwrap();
    let handle = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            loop {
                let mut buf = [0_u8; 4096];
                let size = stream.read(&mut buf).await.unwrap();
                assert!(size > 0);
                request.extend_from_slice(&buf[..size]);
                if request.windows(4).any(|chunk| chunk == b"\r\n\r\n") {
                    break;
                }
            }
            let request = std::str::from_utf8(&request).unwrap();
            assert!(
                request
                    .to_ascii_lowercase()
                    .contains(&format!("authorization: bearer {CANARY}"))
            );
            let body = r#"{"id":"fixture-response","model":"gpt-5","usage":{"input_tokens":17,"output_tokens":9,"total_tokens":26,"cost":"0.031","currency":"CNY"}}"#;
            stream.write_all(format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len(),
            ).as_bytes()).await.unwrap();
        }
    });
    (url, handle)
}

#[tokio::test]
async fn spawned_codex_gets_only_one_attempts_loopback_credentials_and_stop_releases_both_ports() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let store = ConversationStore::new(&root);
    let conversation = store
        .create(
            &NewConversation {
                title: "Managed launch",
                workspace_path: root.to_str(),
                mode: "chat",
                created_at: "2026-12-07T00:00:00Z",
            },
            None,
        )
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let binding = RuntimeBinding {
        kind: RuntimeKind::Codex,
        ..Default::default()
    };
    let instance = RuntimeInstanceStore::new(&root)
        .freeze(Some(&binding))
        .unwrap();
    let frozen: RuntimeFrozenIdentity = serde_json::from_value(json!({
        "runRuntimeKind":"codex","runtimeInstanceId":"codex-default","model":"gpt-5",
        "runId":"run-1","attemptId":"attempt-1","turnId":"turn-1",
    }))
    .unwrap();
    let cancel = CancellationToken::new();
    let identity = GrantIdentity {
        lease_id: "lease-1".into(),
        run_id: frozen.run_id.clone(),
        attempt_id: frozen.attempt_id.clone(),
        instance_id: frozen.runtime_instance_id.clone(),
    };
    let (endpoint, upstream) = upstream().await;
    let observer = Arc::new(LedgerObserver {
        identity: frozen.clone(),
        store,
        conversation,
        workspace: "workspace".into(),
        role: "project_agent".into(),
        matter: Some("matter-1".into()),
        provider_id: "fixture".into(),
        model_provider_id: "fixture-model".into(),
        catalog_provider: "openai".into(),
        configured_rates: None,
        model: "gpt-5".into(),
        state: Mutex::new(ObservationState {
            usage: UsageObservations::new(identity.clone()),
            breakdown: Vec::new(),
            error: None,
        }),
    });
    let lifetime = cancel.child_token();
    let gateway = LoopbackGatewayBridge::bind_scoped(Arc::new(Vault), observer.clone(), &lifetime)
        .await
        .unwrap();
    let grant = gateway
        .issue_grant(GatewayLeaseSpec {
            identity,
            allowed_models: ["gpt-5".into()].into(),
            protocol: GatewayProtocol::OpenAiCompatible,
            upstream_api_root: endpoint,
            provider_id: "fixture".into(),
            ttl: Duration::from_secs(20),
            burst: 4,
            requests_per_minute: 20,
        })
        .unwrap();
    let gateway_addr = gateway.local_addr();
    let mut resources = ExternalLaunchResources {
        lifetime,
        control: None,
        open_code: false,
        scratch_dir: None,
        gateway: Some(GatewayMount {
            _bridge: gateway,
            grant,
            observer: observer.clone(),
            config_home: gateway_config_home(&root, "workspace", "codex-default").unwrap(),
        }),
    };
    resources
        .mount_control(
            &instance,
            McpScopeSpec {
                group_principal: None,
                bot_id: "workspace".into(),
                workspace_id: "workspace".into(),
                run_id: frozen.run_id,
                attempt_id: frozen.attempt_id,
                instance_id: "codex-default".into(),
                role: crate::harness::HarnessRole::Worker,
                matter_id: Some("matter-1".into()),
                session_id: None,
                spec_path: None,
                report_target_path: None,
                allowed_tools: [ControlTool::WorkspaceRead, ControlTool::MemoryPropose].into(),
                permission_tier: RuntimePermissionLevel::Readonly,
                allow_global_memory: false,
                mail: None,
            },
            Arc::new(ControlBroker::default()),
        )
        .await
        .unwrap();
    let control_addr = resources.control.as_ref().unwrap().http.local_addr();
    let env = root.join("fixture-environment");
    let cli = root.join("codex-fixture");
    std::fs::write(
        &cli,
        r#"#!/bin/sh
env > fixture-environment
printf '%s\n' "$@" > fixture-args
IFS= read -r message || exit 1
printf '%s\n' '{"id":1,"result":{"userAgent":"managed-fixture"}}'
while IFS= read -r message; do :; done
"#,
    )
    .unwrap();
    std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
    resources.run(async {
        let launch = AdmittedCodexLaunch(ResolvedLaunch {
 pi_command:None,
            program: cli, effective_path:"/usr/bin:/bin".into(), config_override:None,
        },false);
        let mut driver = CodexAppServerHarness::connect_production(&root, LocalAccessLevel::RestrictedLocal, &binding, launch).await.unwrap();
        let observed = std::fs::read_to_string(env).unwrap();
        let args = std::fs::read_to_string(root.join("fixture-args")).unwrap();
        assert!(!observed.contains(CANARY) && !args.contains(CANARY));
        assert!(observed.contains(&format!("OPENAI_BASE_URL=http://{gateway_addr}/v1")));
        assert!(args.contains(&format!("http://{control_addr}/mcp")));
        let value = |name: &str| observed.lines().find_map(|line| line.strip_prefix(name).and_then(|tail| tail.strip_prefix('='))).unwrap();
        let model_token = value("OPENAI_API_KEY");
        let mcp_token = value("PEER_CONTROL_MCP_TOKEN");
        assert_eq!(model_token.len(), 43);
        assert_eq!(mcp_token.len(), 43);
        assert_ne!(model_token, mcp_token);
        assert!(!args.contains(model_token) && !args.contains(mcp_token));
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let gateway_request = || client.post(format!("http://{gateway_addr}/v1/responses"))
            .bearer_auth(model_token).json(&json!({"model":"gpt-5","input":"fixture"}));
        let mcp_request = |method, params| client.post(format!("http://{control_addr}/mcp")).bearer_auth(mcp_token)
            .json(&json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}));
        for _ in 0..2 {
            let response = gateway_request().send().await.unwrap().error_for_status().unwrap().text().await.unwrap();
            assert!(response.contains("fixture-response"));
            assert!(!response.contains(CANARY));
        }
        let initialized = mcp_request("initialize", json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}}))
            .send().await.unwrap().json::<Value>().await.unwrap();
        assert_eq!(initialized["result"]["protocolVersion"], "2025-06-18");
        client.post(format!("http://{control_addr}/mcp")).bearer_auth(mcp_token)
            .json(&json!({"jsonrpc":"2.0","method":"notifications/initialized"})).send().await.unwrap().error_for_status().unwrap();
        let list = mcp_request("tools/list", json!({})).send().await.unwrap().json::<Value>().await.unwrap();
        assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 1);
        assert_eq!(list["result"]["tools"][0]["name"], "workspace_read");
        cancel.cancel();
        assert!(gateway_request().send().await.is_err());
        assert!(mcp_request("tools/list", json!({})).send().await.is_err());
        for address in [gateway_addr, control_addr] {
            tokio::time::timeout(Duration::from_millis(250), async {
                loop {
                    if tokio::net::TcpStream::connect(address).await
                        .is_err_and(|error| error.kind() == std::io::ErrorKind::ConnectionRefused) { break; }
                    tokio::task::yield_now().await;
                }
            }).await.unwrap();
        }
        driver.stop_process().await.unwrap();
    }).await;
    upstream.await.unwrap();
    assert!(
        observer.state.lock().unwrap().error.is_none(),
        "gateway failed durable settlement"
    );
    let rows = pending::pending_rows(&root);
    assert_eq!(rows.lines().count(), 1);
    assert!(!rows.contains(CANARY));
    let row: Value = serde_json::from_str(rows.trim()).unwrap();
    assert_eq!(row["matterId"], "matter-1");
    assert_eq!(row["inputTokens"], 17);
    assert_eq!(row["outputTokens"], 9);
    assert_eq!(row["currency"], "CNY");
    assert_eq!(row["pricingSource"], "provider_actual");
    assert!(row["estimatedCostUsd"].is_null());
    assert_eq!(row["requestBreakdown"][0]["estimatedCost"], "0.031");
}

#[test]
fn managed_rates_keep_configured_currency_and_select_the_observed_input_tier() {
    let config = json!({
        "channels":[{"id":"channel","currency":"CNY","pricingSource":"manual","inputPrice":"1","outputPrice":"3"}],
        "models":[{"id":"channel::model","longContextInputThreshold":5,
            "longContextInputPrice":"2","longContextOutputPrice":"6"}],
    });
    let rates = GatewayRates::from_selection(
        &config,
        &json!({"modelProviderId":"channel::model"}),
        "channel",
    )
    .unwrap();
    let event = GatewayUsageEvent {
        identity: GrantIdentity {
            lease_id: "lease".into(),
            run_id: "run".into(),
            attempt_id: "attempt".into(),
            instance_id: "instance".into(),
        },
        request_id: "request".into(),
        model: "model".into(),
        prompt_tokens: 6,
        completion_tokens: 4,
        amounts: peer_protocol::UsageAmounts {
            input_tokens: 6,
            output_tokens: 4,
            total_tokens: 10,
            ..Default::default()
        },
        source: crate::gateway_bridge::UsageSource::Gateway,
    };
    let quote = rates.quote(&event).unwrap();
    assert_eq!(quote.currency, "CNY");
    assert_eq!(quote.amount, DecimalAmount::parse("0.000036").unwrap());
    assert_eq!(quote.source, "manual");
}

#[tokio::test]
async fn claude_control_hook_allowlist_follows_mounted_tools_and_keeps_opencode_names_short() {
    let dir = tempfile::tempdir().unwrap();
    let binding = RuntimeBinding {
        kind: RuntimeKind::ClaudeCode,
        ..Default::default()
    };
    let instance = RuntimeInstanceStore::new(dir.path())
        .freeze(Some(&binding))
        .expect("claude manifest");
    let mut resources = ExternalLaunchResources {
        lifetime: CancellationToken::new(),
        gateway: None,
        control: None,
        open_code: true,
        scratch_dir: None,
    };
    resources
        .mount_control(
            &instance,
            McpScopeSpec {
                group_principal: None,
                bot_id: "bot-1".into(),
                workspace_id: "workspace-1".into(),
                run_id: "run-1".into(),
                attempt_id: "attempt-1".into(),
                instance_id: "claude-default".into(),
                role: crate::harness::HarnessRole::Direct,
                matter_id: None,
                session_id: Some("conv-1".into()),
                spec_path: None,
                report_target_path: None,
                allowed_tools: [
                    ControlTool::WorkspaceRead,
                    ControlTool::MatterList,
                    ControlTool::MatterRead,
                    ControlTool::MatterDispatch,
                    ControlTool::MatterPost,
                    ControlTool::MatterCancel,
                    ControlTool::MatterResolve,
                    ControlTool::MatterHandoffRun,
                ]
                .into(),
                permission_tier: RuntimePermissionLevel::Readonly,
                allow_global_memory: false,
                mail: None,
            },
            Arc::new(ControlBroker::default()),
        )
        .await
        .unwrap();

    let mount_id = &resources.control.as_ref().unwrap().id;
    assert_eq!(mount_id.len(), 12);
    assert!(mount_id.bytes().all(|b| b.is_ascii_hexdigit()));
    for tool in ControlTool::ALL {
        let opencode_name = format!("peer_control_{mount_id}_{}", tool.wire_name());
        assert!(
            opencode_name.len() <= 64,
            "opencode tool name too long: {opencode_name}"
        );
    }

    resources
        .run(async {
            for allowed in [
                "mcp__peer_control__workspace_read",
                "mcp__peer_control__matter_list",
                "mcp__peer_control__matter_read",
            ] {
                assert!(
                    allows_control_tool(allowed),
                    "expected mounted tool allowed: {allowed}"
                );
            }
            for denied in [
                "mcp__peer_control__matter_dispatch",
                "mcp__peer_control__matter_post",
                "mcp__peer_control__matter_cancel",
                "mcp__peer_control__matter_resolve",
                "mcp__peer_control__matter_handoff_run",
                "mcp__peer_control__memory_propose",
                "mcp__peer_control__matter_submit",
                "mcp__peer_control__unknown_tool",
                "mcp__other_server__matter_list",
                "Bash",
            ] {
                assert!(
                    !allows_control_tool(denied),
                    "expected unmounted tool denied: {denied}"
                );
            }
        })
        .await;
}

use crate::pending;

//! A credential grant belongs to one managed attempt, including its launcher
//! and its transcript. Disposable probes and BYOS sessions never receive it.
use super::{ControlPlan, ControlSurfaceMode};
use crate::{
    CancellationToken,
    control_mcp::{
        ControlBroker, ControlHttpMount, ControlTool, McpScopeSpec, PeerControlMcpServer,
    },
    conversation_host::DirectTurnToolExecutor,
    credentials::HelperClient,
    gateway_bridge::{
        GatewayAuditEvent, GatewayLeaseSpec, GatewayObserver, GatewayProtocol, GatewayUsageEvent,
        GrantIdentity, LoopbackGatewayBridge, SessionLaunchGrant, UsageObservations,
    },
    manifest::FrozenRuntimeInstance,
    model::wire::Wire,
    model_config::{read, resolve_model},
};
use peer_protocol::{
    DecimalAmount, RequestSpend,
    model_pricing::{CostBasis, PricingContext, Quote, catalog_quote},
    runtime_harness::RuntimeFrozenIdentity,
    runtime_manifest::RuntimeAuthMode,
};
use peer_store::ConversationStore;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    future::Future,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

pub struct ExternalLaunchResources {
    lifetime: CancellationToken,
    gateway: Option<GatewayMount>,
    control: Option<ControlMount>,
    scratch_dir: Option<tempfile::TempDir>,
    open_code: bool,
}

struct ControlMount {
    plan: ControlPlan,
    http: ControlHttpMount,
    broker: Arc<ControlBroker>,
    id: String,
    tools: BTreeSet<ControlTool>,
}

struct GatewayMount {
    _bridge: LoopbackGatewayBridge,
    grant: SessionLaunchGrant,
    observer: Arc<LedgerObserver>,
    config_home: PathBuf,
}

tokio::task_local! {
    static LAUNCH_RESOURCES: ExternalLaunchResources;
}

pub struct ExternalGatewayRequest<'a> {
    pub home: &'a Path,
    pub conversation: &'a str,
    pub workspace: &'a str,
    pub matter: Option<&'a str>,
    pub role: &'a str,
    pub instance: &'a FrozenRuntimeInstance,
    pub identity: &'a RuntimeFrozenIdentity,
    pub model_selection: Option<&'a Value>,
}

impl ExternalLaunchResources {
    pub async fn prepare(
        request: ExternalGatewayRequest<'_>,
        cancel: &CancellationToken,
    ) -> Result<Self, &'static str> {
        let lifetime = cancel.child_token();
        let open_code = request.instance.manifest().id == "opencode";
        let settings = &request.instance.instance.settings;
        if settings.auth_mode != RuntimeAuthMode::PeerGateway {
            return Ok(Self {
                lifetime,
                gateway: None,
                control: None,
                scratch_dir: None,
                open_code,
            });
        }
        let denied = "runtime_gateway_provider_unavailable";
        let protocol = request
            .instance
            .manifest()
            .auth_modes
            .iter()
            .find(|mode| mode.id == RuntimeAuthMode::PeerGateway)
            .and_then(|mode| mode.gateway_protocol.as_deref())
            .ok_or(denied)?;
        let selection = request.model_selection.ok_or(denied)?;
        let config = read(&request.home.join("llm-providers.json")).map_err(|_| denied)?;
        let model = resolve_model(&config, selection).map_err(|_| denied)?;
        let (protocol, suffix) = match (protocol, model.wire) {
            ("openai", Wire::Responses)
                if request.instance.kind() != peer_protocol::runtime_harness::RuntimeKind::Acp =>
            {
                (GatewayProtocol::OpenAiCompatible, "/responses")
            }
            ("openai", Wire::Chat)
                if request.instance.kind()
                    != peer_protocol::runtime_harness::RuntimeKind::Codex =>
            {
                (GatewayProtocol::OpenAiCompatible, "/chat/completions")
            }
            ("anthropic", Wire::Anthropic) => (GatewayProtocol::AnthropicCompatible, "/messages"),
            _ => return Err(denied),
        };
        if model.auth_method != "api_key"
            || !model.key_configured
            || !model.headers.is_empty()
            || request
                .identity
                .model
                .as_deref()
                .is_some_and(|selected| selected != model.model)
        {
            return Err(denied);
        }
        let upstream_api_root = model
            .endpoint
            .strip_suffix(suffix)
            .and_then(|root| reqwest::Url::parse(root).ok())
            .ok_or(denied)?;
        let provider_id = model
            .credential_key
            .strip_prefix("model/")
            .and_then(|key| key.strip_suffix("/api-key"))
            .ok_or(denied)?
            .to_owned();
        let config_home =
            gateway_config_home(request.home, request.workspace, &settings.instance_id)?;
        let identity = GrantIdentity {
            lease_id: uuid::Uuid::new_v4().to_string(),
            run_id: request.identity.run_id.clone(),
            attempt_id: request.identity.attempt_id.clone(),
            instance_id: settings.instance_id.clone(),
        };
        let observer = Arc::new(LedgerObserver {
            identity: request.identity.clone(),
            store: ConversationStore::new(request.home),
            conversation: request.conversation.into(),
            workspace: request.workspace.into(),
            matter: request.matter.map(str::to_owned),
            role: request.role.into(),
            provider_id: provider_id.clone(),
            catalog_provider: model.provider,
            configured_rates: GatewayRates::from_selection(&config, selection, &provider_id),
            model_provider_id: selection["modelProviderId"].as_str().ok_or(denied)?.into(),
            model: model.model.clone(),
            state: Mutex::new(ObservationState {
                usage: UsageObservations::new(identity.clone()),
                error: None,
                breakdown: Vec::new(),
            }),
        });
        let vault = HelperClient::for_home(request.home).map_err(|_| denied)?;
        let bridge =
            LoopbackGatewayBridge::bind_scoped(Arc::new(vault), observer.clone(), &lifetime)
                .await
                .map_err(|_| denied)?;
        let grant = bridge
            .issue_grant(GatewayLeaseSpec {
                identity,
                allowed_models: [model.model].into(),
                protocol,
                upstream_api_root,
                provider_id,
                ttl: Duration::from_secs(2 * 60 * 60),
                burst: 16,
                requests_per_minute: 60,
            })
            .map_err(|_| denied)?;
        Ok(Self {
            lifetime,
            control: None,
            scratch_dir: None,
            open_code,
            gateway: Some(GatewayMount {
                _bridge: bridge,
                grant,
                observer,
                config_home,
            }),
        })
    }

    #[cfg(test)]
    pub(super) fn test_control() -> Self {
        Self {
            lifetime: CancellationToken::new(),
            gateway: None,
            control: None,
            scratch_dir: None,
            open_code: true,
        }
    }

    #[cfg(test)]
    pub(super) async fn mount_control(
        &mut self,
        instance: &FrozenRuntimeInstance,
        scope: McpScopeSpec,
        broker: Arc<ControlBroker>,
    ) -> Result<(), &'static str> {
        let plan = ControlPlan::resolve(instance.manifest(), &scope, Path::new("."), false)?;
        let mut scope = scope;
        scope.allowed_tools = plan.tools().clone();
        self.mount_plan(instance, scope, broker, plan).await
    }
    pub async fn mount_plan(
        &mut self,
        instance: &FrozenRuntimeInstance,
        scope: McpScopeSpec,
        broker: Arc<ControlBroker>,
        plan: ControlPlan,
    ) -> Result<(), &'static str> {
        if plan.mode() == ControlSurfaceMode::None || plan.tools() != &scope.allowed_tools {
            return Err("runtime_control_unavailable");
        }
        if matches!(scope.role, crate::harness::HarnessRole::Worker)
            && scope.permission_tier
                != peer_protocol::runtime_manifest::RuntimePermissionLevel::Readonly
            && self.scratch_dir.is_none()
            && let Ok(dir) = tempfile::Builder::new().prefix("peer-scratch-").tempdir()
        {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ =
                    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700));
            }
            self.scratch_dir = Some(dir);
        }
        let mut server = PeerControlMcpServer::mount_scoped(
            instance.manifest(),
            scope,
            broker.clone(),
            &self.lifetime,
            Some(plan.mode()),
        )
        .map_err(|_| "runtime_control_mcp_unavailable")?;
        if plan.mode() == ControlSurfaceMode::CliFirst {
            server.input_root = Some(plan.root.clone());
        }
        let tools = server.visible_tools().collect();
        let mount = server
            .bind_http_scoped(&self.lifetime)
            .await
            .map_err(|_| "runtime_control_mcp_unavailable")?;
        self.control = Some(ControlMount {
            plan,
            http: mount,
            broker,
            id: uuid::Uuid::new_v4().simple().to_string()[..12].to_owned(),
            tools,
        });
        Ok(())
    }

    pub(crate) fn allows_control_tool(&self, tool_name: &str) -> bool {
        let Some(tool) = parse_claude_control_tool(tool_name) else {
            return false;
        };
        self.control.as_ref().is_some_and(|mount| {
            matches!(
                mount.plan.mode(),
                ControlSurfaceMode::FullMcp | ControlSurfaceMode::ThinReadOnlyMcp
            ) && !self.lifetime.is_cancelled()
                && mount.tools.contains(&tool)
                && (mount.plan.mode() != ControlSurfaceMode::ThinReadOnlyMcp || tool.thin_read())
        })
    }

    pub fn model(&self) -> Option<&str> {
        self.gateway
            .as_ref()
            .map(|gateway| gateway.observer.model.as_str())
    }

    pub fn run<T>(self, future: impl Future<Output = T>) -> impl Future<Output = T> {
        LAUNCH_RESOURCES.scope(self, Box::pin(future))
    }
}

impl Drop for ExternalLaunchResources {
    fn drop(&mut self) {
        self.lifetime.cancel();
        if let Some(mount) = &self.gateway {
            mount.observer.finish();
        }
    }
}

/// Retire the external credentials before waiting for process-tree cleanup.
pub fn revoke_managed_launch() {
    let _ = LAUNCH_RESOURCES.try_with(|resources| resources.lifetime.cancel());
}

fn gateway_config_home(
    home: &Path,
    workspace: &str,
    instance: &str,
) -> Result<PathBuf, &'static str> {
    let fail = "runtime_gateway_config_unavailable";
    let home = home.canonicalize().map_err(|_| fail)?;
    let dir = home
        .join("runtime-gateway-accounts")
        .join(workspace)
        .join(instance);
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&dir).map_err(|_| fail)?;
    if dir.canonicalize().map_err(|_| fail)? != dir {
        return Err(fail);
    }
    Ok(dir)
}

pub fn drive_managed_engine<'a, 'host: 'a, T: 'a>(
    tools: &'a mut DirectTurnToolExecutor<'host>,
    engine: impl Future<Output = T> + 'a,
) -> impl Future<Output = T> + 'a {
    // A host tool call owns a substantial native execution future. Keep
    // it off engine and project actor stacks while the wire is pending.
    let engine = Box::pin(engine);
    Box::pin(async move {
        let broker = LAUNCH_RESOURCES
            .try_with(|resources| resources.control.as_ref().map(|mount| mount.broker.clone()))
            .ok()
            .flatten();
        match broker {
            Some(broker) => broker.drive(tools, engine).await,
            None => engine.await,
        }
    })
}

pub(super) const CONTROL_TOKEN_ENV: &str = "PEER_CONTROL_MCP_TOKEN";

pub(super) fn cli_active() -> bool {
    LAUNCH_RESOURCES
        .try_with(|r| {
            r.control
                .as_ref()
                .is_some_and(|m| m.plan.mode() == ControlSurfaceMode::CliFirst)
        })
        .unwrap_or(false)
}
pub(super) fn cli_environment(
    path: &std::ffi::OsStr,
) -> std::io::Result<Vec<(&'static str, std::ffi::OsString)>> {
    LAUNCH_RESOURCES
        .try_with(|r| {
            let Some(m) = r.control.as_ref() else {
                return Ok(vec![]);
            };
            let Some(alias) = m.plan.alias.as_ref() else {
                return Ok(vec![]);
            };
            let paths = std::iter::once(alias.bin().to_owned())
                .chain(std::env::split_paths(path).filter(|p| p.is_absolute()));
            let path = std::env::join_paths(paths).map_err(std::io::Error::other)?;
            let mut env = vec![
                ("PATH", path),
                ("PEER_CLI_BIN", alias.path().into_os_string()),
                ("PEER_CLI_COMMAND", alias.path().into_os_string()),
                ("PEER_CONTROL_MCP_ENDPOINT", m.http.endpoint().into()),
                ("PEER_CONTROL_URL", m.http.endpoint().into()),
                (CONTROL_TOKEN_ENV, m.http.bearer_token().into()),
                ("PEER_CONTROL_TOKEN", m.http.bearer_token().into()),
            ];
            if let Some(socket) = m.http.socket_path() {
                env.push(("PEER_CONTROL_SOCKET", socket.as_os_str().to_os_string()));
            }
            if let Some(scratch) = r.scratch_dir.as_ref() {
                env.push((
                    "PEER_WORKER_SCRATCH_DIR",
                    scratch.path().as_os_str().to_os_string(),
                ));
            }
            Ok(env)
        })
        .unwrap_or_else(|_| Ok(vec![]))
}

pub(super) fn worker_scratch_dir() -> Option<PathBuf> {
    LAUNCH_RESOURCES
        .try_with(|r| r.scratch_dir.as_ref().map(|d| d.path().to_path_buf()))
        .ok()
        .flatten()
}

pub(super) fn control_socket_dir() -> Option<PathBuf> {
    LAUNCH_RESOURCES
        .try_with(|r| {
            r.control
                .as_ref()
                .filter(|m| m.plan.mode() == ControlSurfaceMode::CliFirst)
                .and_then(|m| m.http.socket_dir().map(Path::to_path_buf))
        })
        .ok()
        .flatten()
}

pub(super) fn managed_cli_alias_path() -> Option<PathBuf> {
    LAUNCH_RESOURCES
        .try_with(|r| {
            r.control
                .as_ref()
                .filter(|m| m.plan.mode() == ControlSurfaceMode::CliFirst)
                .and_then(|m| m.plan.alias.as_ref().map(|a| a.path()))
        })
        .ok()
        .flatten()
}
/// Require an authenticated initialize/initialized/list exchange on this
/// exact mount after the product-specific adapter has opened its session.
pub(super) async fn require_discovery() -> Result<(), &'static str> {
    let Some((ready, lifetime)) = LAUNCH_RESOURCES
        .try_with(|r| {
            let m = r.control.as_ref()?;
            (m.plan.mode() != ControlSurfaceMode::CliFirst)
                .then(|| (m.http.discovery(), r.lifetime.clone()))
        })
        .ok()
        .flatten()
    else {
        return Ok(());
    };
    tokio::select! {
        biased;
        ()=lifetime.cancelled()=>Err("CANCELLED"),
        ()=ready.cancelled()=>Ok(()),
        ()=tokio::time::sleep(Duration::from_secs(4))=>Err("runtime_control_discovery_timeout"),
    }
}
pub(super) fn control_endpoint() -> Option<String> {
    LAUNCH_RESOURCES
        .try_with(|resources| {
            resources
                .control
                .as_ref()
                .filter(|m| {
                    matches!(
                        m.plan.mode(),
                        ControlSurfaceMode::FullMcp | ControlSurfaceMode::ThinReadOnlyMcp
                    )
                })
                .map(|mount| mount.http.endpoint())
        })
        .ok()
        .flatten()
}

pub(super) fn control_bearer() -> Option<String> {
    LAUNCH_RESOURCES
        .try_with(|resources| {
            resources
                .control
                .as_ref()
                .filter(|m| {
                    matches!(
                        m.plan.mode(),
                        ControlSurfaceMode::FullMcp | ControlSurfaceMode::ThinReadOnlyMcp
                    )
                })
                .map(|mount| mount.http.bearer_token().to_owned())
        })
        .ok()
        .flatten()
}

pub(super) fn managed_launch_id() -> Option<String> {
    gateway_launch_id().or_else(|| {
        LAUNCH_RESOURCES
            .try_with(|resources| resources.control.as_ref().map(|mount| mount.id.clone()))
            .ok()
            .flatten()
    })
}

pub(super) fn gateway_model() -> Option<String> {
    LAUNCH_RESOURCES
        .try_with(|resources| resources.model().map(str::to_owned))
        .ok()
        .flatten()
}

pub(super) fn gateway_launch_id() -> Option<String> {
    LAUNCH_RESOURCES
        .try_with(|resources| {
            resources
                .gateway
                .as_ref()
                .map(|mount| mount.grant.identity().lease_id.clone())
        })
        .ok()
        .flatten()
}

pub(super) fn gateway_config_dir() -> Option<PathBuf> {
    LAUNCH_RESOURCES
        .try_with(|resources| {
            resources
                .gateway
                .as_ref()
                .map(|mount| mount.config_home.clone())
        })
        .ok()
        .flatten()
}

pub(super) fn gateway_environment() -> Vec<(String, String)> {
    LAUNCH_RESOURCES
        .try_with(|resources| {
            resources
                .gateway
                .as_ref()
                .map(|mount| mount.grant.build_child_env())
                .unwrap_or_default()
        })
        .unwrap_or_default()
}

pub(super) fn parse_claude_control_tool(tool_name: &str) -> Option<ControlTool> {
    let bare = tool_name.strip_prefix("mcp__peer_control__")?;
    ControlTool::from_wire_name(bare)
}

pub(crate) fn allows_control_tool(tool_name: &str) -> bool {
    LAUNCH_RESOURCES
        .try_with(|resources| resources.allows_control_tool(tool_name))
        .unwrap_or(false)
}

pub(super) fn acp_control_name() -> String {
    LAUNCH_RESOURCES
        .try_with(|resources| {
            resources
                .control
                .as_ref()
                .filter(|_| resources.open_code)
                .map(|mount| format!("peer_control_{}", mount.id))
        })
        .ok()
        .flatten()
        .unwrap_or_else(|| "peer_control".to_owned())
}

pub(super) fn open_code_configuration(policy: &str) -> Option<Result<String, &'static str>> {
    LAUNCH_RESOURCES
        .try_with(|resources| {
            (resources.open_code && (resources.gateway.is_some() || resources.control.is_some()))
                .then(|| {
                    let mut config: Value = serde_json::from_str(policy)
                        .map_err(|_| "runtime_acp_policy_unverified")?;
                    if let Some(mount) = &resources.control
                        && mount.plan.mode() == ControlSurfaceMode::CliFirst
                    {
                        let policies = config["policies"]
                            .as_array_mut()
                            .ok_or("runtime_acp_policy_unverified")?;
                        policies.push(
                            json!({"action":"tool.use","resource":"shell:*","effect":"allow"}),
                        );
                        config["permission"] = json!({"bash":"ask"});
                    } else if let Some(mount) = &resources.control {
                        configure_open_code_control(
                            &mut config,
                            &acp_control_name(),
                            &mount.tools,
                        )?;
                    }
                    if let Some(gateway) = &resources.gateway {
                        let env = gateway.grant.build_child_env();
                        let base = env
                            .iter()
                            .find(|(key, _)| key == "OPENAI_BASE_URL")
                            .map(|(_, url)| url)
                            .ok_or("runtime_gateway_provider_unavailable")?;
                        let model = gateway.observer.model.as_str();
                        config["model"] = format!("peer-gateway/{model}").into();
                        config["enabled_providers"] = json!(["peer-gateway"]);
                        config["provider"] = json!({"peer-gateway": {
                            "npm":"@ai-sdk/openai-compatible",
                            "name":"Peer gateway",
                            "options":{"baseURL":base,"apiKey":"{env:OPENAI_API_KEY}"},
                            "models":{model:{"name":model}},
                        }});
                    }
                    Ok(config.to_string())
                })
        })
        .ok()
        .flatten()
}

fn configure_open_code_control(
    config: &mut Value,
    server: &str,
    tools: &BTreeSet<ControlTool>,
) -> Result<(), &'static str> {
    // OpenCode otherwise puts MCP tools inside its general execute tool.
    // Offer each forwarding tool directly. Its own MCP server and Core
    // remain responsible for argument, scope and permission checks.
    let mut permission = json!({"execute":"deny"});
    let policies = config["policies"]
        .as_array_mut()
        .ok_or("runtime_acp_policy_unverified")?;
    policies.push(json!({"action":"mcp.use","resource":server,"effect":"allow"}));
    for tool in tools {
        let tool = serde_json::to_value(tool).map_err(|_| "runtime_acp_policy_unverified")?;
        let tool = tool.as_str().ok_or("runtime_acp_policy_unverified")?;
        let name = format!("{server}_{tool}");
        permission[&name] = "allow".into();
        let resource = format!("{name}:*");
        for action in ["tool.use", "experimental.tool.auto"] {
            policies.push(json!({"action":action,"resource":resource,"effect":"allow"}));
        }
    }
    config["permission"] = permission;
    Ok(())
}

// Drivers report lifetime or rollup counters without an upstream request ID.
// Only the gateway has per-request provider identity on a managed launch.
pub(super) fn gateway_accounting() -> bool {
    LAUNCH_RESOURCES
        .try_with(|resources| resources.gateway.is_some())
        .unwrap_or(false)
}

struct GatewayRates {
    currency: String,
    source: &'static str,
    standard: [Option<DecimalAmount>; 4],
    long: Option<(u64, [Option<DecimalAmount>; 4])>,
}

impl GatewayRates {
    fn from_selection(config: &Value, selection: &Value, group: &str) -> Option<Self> {
        let channel = config["channels"]
            .as_array()?
            .iter()
            .find(|row| row["id"] == group)?;
        let model = config["models"]
            .as_array()?
            .iter()
            .find(|row| row["id"] == selection["modelProviderId"])?;
        let read = |key| model.get(key).or_else(|| channel.get(key));
        let source = match read("pricingSource").and_then(Value::as_str) {
            Some("manual") => "manual",
            Some("provider") | None => "provider",
            _ => return None,
        };
        let amount = |key| {
            let value = read(key)?;
            value
                .as_number()
                .and_then(DecimalAmount::from_number)
                .or_else(|| value.as_str().and_then(DecimalAmount::parse))
        };
        Some(Self {
            currency: read("currency")
                .and_then(Value::as_str)
                .filter(|currency| matches!(*currency, "USD" | "CNY"))
                .unwrap_or("USD")
                .into(),
            source,
            standard: [
                "inputPrice",
                "outputPrice",
                "cacheReadPrice",
                "cacheWritePrice",
            ]
            .map(amount),
            long: read("longContextInputThreshold")
                .and_then(Value::as_u64)
                .map(|n| {
                    (
                        n,
                        [
                            "longContextInputPrice",
                            "longContextOutputPrice",
                            "longContextCacheReadPrice",
                            "longContextCacheWritePrice",
                        ]
                        .map(amount),
                    )
                }),
        })
    }

    fn quote(&self, event: &GatewayUsageEvent) -> Option<Quote> {
        let usage = &event.amounts;
        let observed_input =
            usage.input_tokens + usage.cache_read_tokens + usage.cache_write_tokens;
        let rates = self
            .long
            .as_ref()
            .filter(|(n, _)| observed_input > *n)
            .map_or(&self.standard, |(_, rates)| rates);
        if usage.total_tokens == 0 || rates.iter().all(Option::is_none) {
            return None;
        }
        let counts = [
            usage.input_tokens,
            usage.output_tokens,
            usage.cache_read_tokens,
            usage.cache_write_tokens,
        ];
        let total = counts
            .into_iter()
            .zip(rates.iter().copied())
            .filter(|(tokens, _)| *tokens > 0)
            .try_fold(DecimalAmount::ZERO, |sum, (tokens, rate)| {
                sum.checked_add(DecimalAmount::from_rate(rate?, tokens)?)
            })?;
        Some(Quote::new(total, &self.currency, self.source))
    }
}

struct ObservationState {
    breakdown: Vec<RequestSpend>,
    usage: UsageObservations,
    error: Option<&'static str>,
}

struct LedgerObserver {
    identity: RuntimeFrozenIdentity,
    store: ConversationStore,
    conversation: String,
    workspace: String,
    matter: Option<String>,
    role: String,
    provider_id: String,
    model_provider_id: String,
    catalog_provider: String,
    configured_rates: Option<GatewayRates>,
    model: String,
    state: Mutex<ObservationState>,
}

impl GatewayObserver for LedgerObserver {
    fn audit(&self, _: GatewayAuditEvent<'_>) {}

    fn usage(&self, event: GatewayUsageEvent) {
        self.usage_with_provider_cost(event, None);
    }

    fn usage_with_provider_cost(&self, event: GatewayUsageEvent, cost: Option<Quote>) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        match state.usage.deduplicate_usage_observation(&event) {
            Ok(false) => return,
            Ok(true) => {}
            Err(code) => {
                state.error = Some(code);
                return;
            }
        }
        if let Some(spend) = self.spend(&event, cost) {
            state.breakdown.push(spend);
        }
    }
}

impl LedgerObserver {
    // A grant owns one frozen attempt. Provider callbacks only update its
    // in-memory aggregate. Revocation closes that aggregate even on Stop.
    fn finish(&self) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        let mut usage = state.usage.snapshot().turn_total;
        if usage.provider_request_count == 0 {
            return;
        }
        usage.request_breakdown = std::mem::take(&mut state.breakdown);
        drop(state);
        let mut attrs = json!({
            "id":format!("gateway-{}",self.identity.turn_id),"streamId":self.identity.turn_id,
            "role":self.role,"workspaceId":self.workspace,"model":self.model,
            "modelProviderId":self.model_provider_id,"providerName":self.catalog_provider,
            "groupId":self.provider_id,"costBasis":CostBasis::ApiActual,
        });
        self.identity
            .attribute(&mut attrs, &self.workspace, self.matter.as_deref());
        let _ = self
            .store
            .finish_runtime_usage(&self.conversation, &usage, &attrs);
    }

    fn spend(&self, event: &GatewayUsageEvent, actual: Option<Quote>) -> Option<RequestSpend> {
        let at = crate::capability::now();
        let request_id = event.usage_dedup_key();
        let quote = actual
            .or_else(|| {
                self.configured_rates
                    .as_ref()
                    .and_then(|rates| rates.quote(event))
            })
            .or_else(|| {
                let context = PricingContext {
                    domestic_cny: matches!(
                        self.catalog_provider.as_str(),
                        "deepseek" | "zhipuai" | "moonshotai-cn" | "alibaba-cn"
                    ) || self
                        .configured_rates
                        .as_ref()
                        .is_some_and(|rates| rates.currency == "CNY"),
                    prompt_tokens: Some(event.prompt_tokens),
                    ..Default::default()
                };
                catalog_quote(
                    Some(&self.catalog_provider),
                    &event.model,
                    &at,
                    &event.amounts,
                    &context,
                )
            });
        quote.map(|quote| RequestSpend {
            fast_mode: None,
            service_tier: None,
            id: request_id,
            at,
            group_id: self.provider_id.clone(),
            model: event.model.clone(),
            model_version: None,
            raw_prompt_tokens: Some(event.prompt_tokens),
            usage: Some(event.amounts.clone()),
            estimated_cost_usd: (quote.currency == "USD").then_some(quote.amount),
            estimated_cost: Some(quote.amount),
            pricing_source: Some(quote.source.into()),
            catalog_version: quote.catalog_version.map(str::to_owned),
            currency: Some(quote.currency),
            cost_basis: Some(CostBasis::ApiActual),
        })
    }
}

#[cfg(all(test, unix))]
#[path = "launch_resources_tests.rs"]
mod tests;

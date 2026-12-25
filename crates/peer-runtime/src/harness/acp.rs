//! Bounded ACP NDJSON client. Setup, turn and reverse RPC IDs have separate
//! lifetimes. The transport never dispatches a local capability on its own.
use super::{
    ExternalImageAttachment, HarnessTranscript, MULTIMODAL_FRAME_LIMIT, MULTIMODAL_WRITE_TIMEOUT,
    RuntimePool,
    cli_resolve::ResolvedLaunch,
    pool::{LaunchKey, Lease, Process},
    process::ManagedCli,
};
use crate::manifest::{FrozenRuntimeInstance, contains_secret};
use peer_protocol::{
    RuntimeTurnUsage, UsageAmounts,
    model_routing::{RoutingRuntimeModel, sort_reasoning_efforts},
    runtime_harness::{
        ApprovalBridge, QuotaSource, RuntimeBinding, RuntimeCapabilities, RuntimeFrozenIdentity,
    },
    runtime_manifest::{RuntimeManifest, RuntimeTransport},
};
use serde_json::{Value, json};
use std::{
    collections::{HashSet, VecDeque},
    path::{Path, PathBuf},
    time::Duration,
};

const FRAME_LIMIT: usize = 1024 * 1024;
const SETUP_BUDGET: Duration = Duration::from_secs(5);
/// Cold `initialize` on a managed engine can sit close to the ordinary setup budget.
pub(super) const INITIALIZE_BUDGET: Duration = Duration::from_secs(8);
/// `session/new` catalog reads are slower than the handshake. Cursor Agent needs more than 7s.
pub(super) const CATALOG_PROBE_BUDGET: Duration = Duration::from_secs(15);
const WRITE_BUDGET: Duration = Duration::from_secs(2);
const CANCEL_BUDGET: Duration = Duration::from_millis(1500);
/// Best-effort `session/close` after a catalog read. A silent agent must not add the setup budget.
const CLOSE_BUDGET: Duration = Duration::from_millis(500);

const SESSION_BUDGET: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct AcpTimeout {
    pub method: &'static str,
    pub phase: &'static str,
    pub budget_ms: u64,
    pub elapsed_ms: u64,
}

impl AcpTimeout {
    pub fn is_resume_response(&self) -> bool {
        matches!(self.method, "session/load" | "session/resume") && self.phase == "response"
    }
}

pub struct GenericAcpClientDriver {
    account_key: Option<String>,
    session_budget: Duration,
    timeout: Option<AcpTimeout>,
    cli: ManagedCli,
    cwd: PathBuf,
    wire_version: u64,
    agent: Value,
    sequence: u64,
    session: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    /// Latest config options or legacy model catalog from the current session.
    /// A reused hot session does not send those options again.
    config_options: Option<Value>,
    fast_mode: bool,
    turn: Option<Turn>,
    pending: Option<AcpPermission>,
    deferred: VecDeque<Value>,
    prompt_rpc_error_code: Option<i64>,
    usage_fields: Value,
    antigravity_schema_dir: Option<approval::ControlSchemaDirectory>,
}

struct Turn {
    request_id: u64,
    acknowledged: bool,
    running: bool,
    terminal: Option<String>,
    keep_process: bool,
    seen_approvals: HashSet<String>,
    identity: RuntimeFrozenIdentity,
    transcript: HarnessTranscript,
}

impl GenericAcpClientDriver {
    pub fn observed_usage(&self) -> Option<UsageAmounts> {
        reported_usage(&self.usage_fields).map(|u| u.amounts)
    }
    pub fn usage_fields(&self) -> &Value {
        &self.usage_fields
    }
    pub fn prompt_rpc_error_code(&self) -> Option<i64> {
        self.prompt_rpc_error_code
    }

    pub fn session_id(&self) -> Option<&str> {
        self.session.as_deref()
    }
}

#[derive(Debug)]
pub struct AcpOpened {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub resume_diagnostic: Option<&'static str>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct AcpCatalog {
    pub raw_count: usize,
    pub models: Vec<String>,
    pub efforts: Vec<String>,
    pub default_effort: Option<String>,
    pub routing_models: Vec<RoutingRuntimeModel>,
}

/// A catalog probe is success, a sign-in failure, or a transport failure.
/// An engine that completes `session/new` and declares no models is still [`Ready`](Self::Ready).
#[derive(Debug)]
pub(super) enum AcpCatalogProbe {
    Ready(AcpCatalog),
    AuthRequired,
    Failed(&'static str),
}

struct OfferedModel {
    id: String,
    label: String,
}

#[derive(Debug)]
pub enum AcpEvent {
    Text(String),
    Thought(String),
    Tool {
        id: String,
        update: Value,
    },
    Usage {
        used: u64,
        size: u64,
    },
    UsageChanged,
    Permission(AcpPermission),
    PermissionDenied {
        id: Option<String>,
        denial: AcpPermissionDenial,
    },
    Completed {
        reason: String,
    },
}

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpPermissionDenial {
    pub denial_reason_code: &'static str,
    pub denied_tool: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub denied_tool_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub denied_target_category: Option<AcpDeniedTargetCategory>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub denied_target_summary: Option<String>,
}

#[derive(Clone, Copy, Debug, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpDeniedTargetCategory {
    WorkspaceFile,
    OutsideWorkspace,
    ProtectedPath,
    ManagedWorktree,
    GitMetadata,
    CredentialPayload,
    CommandPolicy,
    RuntimePolicy,
}

#[derive(Clone, Debug)]
pub struct AcpPermission {
    rpc_id: Value,
    allowed_once: Option<String>,
    allow_always: Option<String>,
    denied: Option<String>,
    reject_always: Option<String>,
    pub tool: Value,
}

impl AcpPermission {
    fn from_request(frame: &Value) -> Self {
        let mut request = Self {
            rpc_id: frame["id"].clone(),
            allowed_once: None,
            allow_always: None,
            denied: None,
            reject_always: None,
            tool: frame["params"]["toolCall"].clone(),
        };
        let Some(options) = frame["params"]["options"]
            .as_array()
            .filter(|options| options.len() <= 32)
        else {
            return request;
        };
        let mut unique = std::collections::HashSet::new();
        for option in options {
            let Some(id) = safe_id(&option["optionId"]).filter(|id| unique.insert(id.clone()))
            else {
                request.allowed_once = None;
                request.allow_always = None;
                request.denied = None;
                request.reject_always = None;
                break;
            };
            match option["kind"].as_str() {
                Some("allow_once") if request.allowed_once.is_none() => {
                    request.allowed_once = Some(id)
                }
                Some("allow_always") if request.allow_always.is_none() => {
                    request.allow_always = Some(id)
                }
                Some("reject_once") if request.denied.is_none() => request.denied = Some(id),
                Some("reject_always") if request.reject_always.is_none() => {
                    request.reject_always = Some(id)
                }
                _ => {}
            }
        }
        request
    }

    /// A single approval requires `allow_once`.
    /// Peer retains durable decisions locally. Rejection prefers `reject_once`,
    /// then `reject_always`, and otherwise cancels instead of inventing a deny.
    pub(super) fn outcome_body(&self, allow: bool, cancelled: bool, _permanent: bool) -> Value {
        let option = if cancelled {
            None
        } else if allow {
            self.allowed_once.as_deref()
        } else {
            self.denied.as_deref().or(self.reject_always.as_deref())
        };
        option.map_or_else(
            || json!({"outcome":"cancelled"}),
            |id| json!({"outcome":"selected","optionId":id}),
        )
    }
}

fn acp_text(value: &Value) -> &str {
    value.as_str().unwrap_or("").trim()
}

fn acp_clip(value: &str, max: usize) -> String {
    let value = value.trim();
    if crate::manifest::contains_secret(value) {
        return "[redacted]".into();
    }
    let mut end = value.len().min(max);
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_owned()
}

/// Real tool title, falling back to `acp.<kind>` only when the title and name are empty.
pub fn acp_tool_name(update: &Value) -> String {
    let nested = &update["toolCall"];
    let raw = if update["rawInput"].is_object() {
        &update["rawInput"]
    } else {
        &nested["rawInput"]
    };
    let field = |key: &str| {
        [raw, update, nested]
            .into_iter()
            .map(|source| acp_text(&source[key]))
            .find(|text| !text.is_empty())
            .unwrap_or_default()
    };
    let server = field("serverName");
    let tool = field("toolName");
    if !server.is_empty() && !tool.is_empty() {
        return acp_clip(&format!("{server}/{tool}"), 160);
    }
    for candidate in [
        tool,
        acp_text(&update["title"]),
        acp_text(&nested["title"]),
        acp_text(&raw["name"]),
        acp_text(&update["name"]),
        acp_text(&nested["name"]),
    ] {
        if !candidate.is_empty() {
            return acp_clip(candidate, 160);
        }
    }
    let kind = acp_text(&update["kind"]);
    let kind = if kind.is_empty() {
        acp_text(&nested["kind"])
    } else {
        kind
    };
    if !kind.is_empty() {
        return acp_clip(&format!("acp.{kind}"), 160);
    }
    "acp.tool".into()
}

/// Bounded command, path, or MCP identity. Secrets are replaced before display.
pub fn acp_tool_input(update: &Value) -> Value {
    let nested = &update["toolCall"];
    let raw = if update["rawInput"].is_object() {
        &update["rawInput"]
    } else {
        &nested["rawInput"]
    };
    let mut summary = serde_json::Map::new();
    for key in [
        "command",
        "cmd",
        "CommandLine",
        "commandLine",
        "command_line",
        "path",
        "file",
        "file_path",
        "filePath",
        "url",
        "query",
        "pattern",
        "toolName",
        "serverName",
        "name",
    ] {
        let text = acp_text(&raw[key]);
        if !text.is_empty() {
            let out_key = if matches!(key, "CommandLine" | "commandLine" | "command_line")
                && !summary.contains_key("command")
            {
                "command"
            } else {
                key
            };
            summary.insert(out_key.into(), json!(acp_clip(text, 500)));
        }
    }
    if summary.is_empty() {
        let path = acp_text(&update["locations"][0]["path"]);
        let path = if path.is_empty() {
            acp_text(&nested["locations"][0]["path"])
        } else {
            path
        };
        if !path.is_empty() {
            summary.insert("path".into(), json!(acp_clip(path, 500)));
        }
    }
    Value::Object(summary)
}

fn acp_message(value: &Value) -> String {
    if let Some(text) = value.as_str() {
        return text.trim().to_owned();
    }
    acp_text(&value["message"]).to_owned()
}

pub fn acp_tool_error(update: &Value) -> Option<String> {
    let nested = &update["toolCall"];
    for output in [
        &update["rawOutput"],
        &nested["rawOutput"],
        &update["rawOutput"]["result"],
        &nested["rawOutput"]["result"],
        update,
        nested,
    ] {
        if output["isError"] == true || output["structuredContent"]["ok"] == false {
            return Some(
                output["content"][0]["text"]
                    .as_str()
                    .or_else(|| output["structuredContent"]["error"].as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Tool failed")
                    .chars()
                    .take(500)
                    .collect(),
            );
        }
    }
    let failed_update = update["status"]
        .as_str()
        .or_else(|| nested["status"].as_str())
        .and_then(acp_tool_terminal)
        == Some(false)
        || update["isError"].as_bool() == Some(true)
        || nested["isError"].as_bool() == Some(true);
    let mut parts = Vec::new();
    for value in [
        &update["rawOutput"]["error"],
        &update["error"],
        &nested["rawOutput"]["error"],
        &nested["error"],
    ] {
        let text = acp_message(value);
        if !text.is_empty() {
            parts.push(text);
        }
    }
    if failed_update {
        for value in [
            &update["rawOutput"]["message"],
            &nested["rawOutput"]["message"],
        ] {
            let text = acp_message(value);
            if !text.is_empty() {
                parts.push(text);
            }
        }
        for content in update["content"]
            .as_array()
            .into_iter()
            .chain(nested["content"].as_array())
            .flatten()
        {
            let text = acp_text(&content["text"]);
            let text = if text.is_empty() {
                acp_text(&content["content"]["text"])
            } else {
                text
            };
            if !text.is_empty() {
                parts.push(text.to_owned());
            }
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(acp_clip(&parts.join("\n"), 500))
    }
}

pub fn acp_permission_denied_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("denied permission")
        || lower.contains("permission denied")
        || lower.contains("user denied")
        || text.contains("未获权限")
}

/// `Some(true)` is a successful terminal status. `Some(false)` is a failed one.
pub fn acp_tool_terminal(status: &str) -> Option<bool> {
    match status {
        "completed" | "success" | "ok" => Some(true),
        "failed" | "error" | "denied" | "cancelled" | "canceled" => Some(false),
        _ => None,
    }
}

impl GenericAcpClientDriver {
    pub(super) async fn connect(
        manifest: &RuntimeManifest,
        launch: &ResolvedLaunch,
        args: &[&str],
        cwd: &Path,
        probe: bool,
    ) -> Result<Self, &'static str> {
        Self::connect_observed(manifest, launch, args, cwd, probe, &mut None).await
    }

    pub fn timeout(&self) -> Option<AcpTimeout> {
        self.timeout
    }

    fn timed_out(
        &mut self,
        method: &'static str,
        phase: &'static str,
        budget: Duration,
        start: tokio::time::Instant,
    ) -> &'static str {
        self.timeout = Some(AcpTimeout {
            method,
            phase,
            budget_ms: budget.as_millis() as u64,
            elapsed_ms: start.elapsed().as_millis() as u64,
        });
        "runtime_protocol_timeout"
    }

    async fn connect_observed(
        manifest: &RuntimeManifest,
        launch: &ResolvedLaunch,
        args: &[&str],
        cwd: &Path,
        probe: bool,
        timeout: &mut Option<AcpTimeout>,
    ) -> Result<Self, &'static str> {
        if manifest.transport != RuntimeTransport::AcpStdio {
            return Err("runtime_acp_transport_unavailable");
        }
        let antigravity_schema_dir = (!probe && manifest.id == "antigravity_acp")
            .then(|| approval::antigravity_schema_dir(args))
            .flatten();
        let cli = ManagedCli::spawn_acp(launch, args, cwd, probe, manifest.acp_policy.as_ref())
            .await
            .map_err(|_| "runtime_spawn_failed")?;
        let mut client = Self {
            account_key: None,
            session_budget: SESSION_BUDGET,
            timeout: None,
            cli,
            cwd: cwd.into(),
            wire_version: 0,
            agent: Value::Null,
            sequence: 0,
            session: None,
            model: None,
            effort: None,
            config_options: None,
            fast_mode: false,
            turn: None,
            pending: None,
            deferred: VecDeque::new(),
            prompt_rpc_error_code: None,
            usage_fields: json!({}),
            antigravity_schema_dir,
        };
        let info = json!({"name":"peer", "version":env!("CARGO_PKG_VERSION")});
        // V1 servers recognize clientInfo/clientCapabilities and explicitly
        // select 1 when receiving the newer version. No reconnect or replay.
        let params = json!({"protocolVersion":2,"info":info,"capabilities":{},"clientInfo":info,"clientCapabilities":{}});
        let result = client
            .request_within(INITIALIZE_BUDGET, "initialize", params)
            .await
            .and_then(|agent| {
                client.wire_version = match agent["protocolVersion"].as_u64() {
                    Some(version @ (1 | 2)) => version,
                    _ => return Err("runtime_acp_version_unsupported"),
                };
                client.agent = agent;
                Ok(())
            });
        if let Err(error) = result {
            *timeout = client.timeout;
            client.stop().await?;
            return Err(error);
        }
        Ok(client)
    }

    pub(super) fn capabilities(
        &self,
        manifest: &RuntimeManifest,
        verified: bool,
    ) -> RuntimeCapabilities {
        RuntimeCapabilities {
            supports_direct_chat: manifest.capabilities.direct_chat && verified,
            supports_persistent_thread: manifest.capabilities.persistent_thread
                && self.can_resume(),
            supports_mid_turn_steer: false,
            supports_approval_bridge: if verified && manifest.capabilities.approval_bridge {
                ApprovalBridge::Callback
            } else {
                ApprovalBridge::ReadOnly
            },
            supports_mcp_passthrough: self.supports_http_mcp(),
            supports_browser_native: false,
            supports_resume: self.can_resume(),
            supports_cancel: manifest.capabilities.mid_turn_cancel,
            supports_pre_dispatch_round_limit: false,
            supports_process_tree_containment: cfg!(any(
                target_os = "macos",
                target_os = "linux",
                windows
            )),
            supports_image_input: Some(self.supports_image_prompt()),
            quota_source: QuotaSource::Log,
            models: vec![],
            efforts: vec![],
        }
    }

    pub fn supports_image_prompt(&self) -> bool {
        self.agent["agentCapabilities"]["promptCapabilities"]["image"] == true
            || self.agent["capabilities"]["prompt"]["image"] == true
    }

    /// Open a disposable session and read the agent's declared models and efforts.
    /// One optional model switch refreshes that model's thought levels. A missing
    /// thought-level option stays empty; nothing is invented.
    /// Authentication failures and timeouts stay distinct from an empty catalog.
    pub(super) async fn probe_catalog(&mut self, preferred_model: Option<&str>) -> AcpCatalogProbe {
        self.probe_catalog_within(preferred_model, CATALOG_PROBE_BUDGET)
            .await
    }

    pub(super) async fn probe_catalog_within(
        &mut self,
        preferred_model: Option<&str>,
        budget: Duration,
    ) -> AcpCatalogProbe {
        let params = json!({"cwd":self.cwd,"mcpServers":[]});
        let options = match self.request_within(budget, "session/new", params).await {
            Ok(options) => options,
            Err("runtime_acp_auth_required") => return AcpCatalogProbe::AuthRequired,
            Err("runtime_protocol_timeout") => {
                return AcpCatalogProbe::Failed("runtime_catalog_probe_timeout");
            }
            Err(code) => return AcpCatalogProbe::Failed(code),
        };
        let Some(session) = safe_id(&options["sessionId"]) else {
            return AcpCatalogProbe::Failed("runtime_invalid_identity");
        };
        self.session = Some(session);
        let raw_count = model_config(&options).map_or_else(
            || {
                options["models"]["availableModels"]
                    .as_array()
                    .map_or(0, Vec::len)
            },
            |c| {
                c["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|v| v["options"].as_array().map_or(1, Vec::len))
                    .sum()
            },
        );
        let models = offered_models(&options);
        let mut active = options;
        let switched = preferred_model.and_then(|target| {
            let config_id = model_config(&active).and_then(|option| safe_id(&option["id"]));
            let session = self.session.clone();
            (models.iter().any(|model| model.id == target)
                && current_model(&active).as_deref() != Some(target))
            .then_some(())
            .and_then(|_| {
                config_id
                    .zip(session)
                    .map(|(config_id, session)| (target, config_id, session))
            })
        });
        if let Some((target, config_id, session)) = switched
            && let Ok(selection) = self
                .request(
                    "session/set_config_option",
                    json!({"sessionId": session, "configId": config_id, "value": target}),
                )
                .await
            && has_config_options(&selection)
        {
            active = selection;
        }
        let mut efforts = offered_efforts(&active);
        efforts.retain(|effort| super::instance::safe_effort_id(effort));
        let default_effort = if efforts.is_empty() {
            None
        } else {
            current_effort(&active).filter(|effort| {
                super::instance::safe_effort_id(effort)
                    && efforts.iter().any(|level| level == effort)
            })
        };
        let vision = self.supports_image_prompt();
        let routing_models = models
            .iter()
            .filter(|model| super::instance::safe_catalog_id(&model.id))
            .map(|model| RoutingRuntimeModel {
                supports_fast_mode: speed_option(&active).is_some(),
                id: model.id.clone(),
                label: model.label.clone(),
                family: String::new(),
                supports_vision: vision,
                reasoning_effort_levels: efforts.clone(),
                default_reasoning_effort: default_effort.clone(),
            })
            .collect();
        let models = models.into_iter().map(|model| model.id).collect();
        if let Some(session) = self.session.clone() {
            let _ = self
                .request_within(CLOSE_BUDGET, "session/close", json!({"sessionId": session}))
                .await;
            self.forget_session();
        }
        AcpCatalogProbe::Ready(AcpCatalog {
            raw_count,
            models,
            efforts,
            default_effort,
            routing_models,
        })
    }

    pub(super) fn agent_version(&self) -> Option<String> {
        let primary = if self.wire_version == 1 {
            "agentInfo"
        } else {
            "info"
        };
        let secondary = if self.wire_version == 1 {
            "info"
        } else {
            "agentInfo"
        };
        [primary, secondary].into_iter().find_map(|key| {
            self.agent[key]["version"]
                .as_str()
                .and_then(super::instance::bounded_release)
        })
    }

    fn supports_http_mcp(&self) -> bool {
        if self.wire_version == 1 {
            self.agent["agentCapabilities"]["mcpCapabilities"]["http"] == true
        } else {
            self.agent["capabilities"]["session"]["mcp"]["http"] == true
        }
    }

    pub fn has_managed_control(&self) -> bool {
        super::launch_resources::cli_active()
            || self.supports_http_mcp() && super::launch_resources::control_endpoint().is_some()
    }

    fn control_schema_dir(&self) -> Option<&approval::ControlSchemaDirectory> {
        self.antigravity_schema_dir.as_ref().filter(|_| {
            self.session.is_some()
                && super::launch_resources::control_endpoint().is_some()
                && self.has_managed_control()
                && super::launch_resources::acp_control_name() == "peer_control"
        })
    }

    fn managed_mcp_servers(&self) -> Value {
        if self.supports_http_mcp()
            && let Some((url, token)) = super::launch_resources::control_endpoint()
                .zip(super::launch_resources::control_bearer())
        {
            let name = super::launch_resources::acp_control_name();
            return json!([{"type":"http","name":name,"url":url,
                "headers":[{"name":"Authorization","value":format!("Bearer {token}")}]}]);
        }
        json!([])
    }

    fn can_resume(&self) -> bool {
        if self.wire_version == 1 {
            self.agent["agentCapabilities"]["loadSession"] == true
        } else {
            self.agent["capabilities"]["session"].is_object()
        }
    }

    fn can_close(&self) -> bool {
        self.wire_version == 2 && self.can_resume()
            || self.agent["agentCapabilities"]["sessionCapabilities"]["close"].is_object()
    }

    pub(super) fn pid(&self) -> u32 {
        self.cli.pid()
    }

    pub(super) async fn stop(&mut self) -> Result<(), &'static str> {
        if self.turn.is_none()
            && self.timeout.is_none()
            && self.can_close()
            && let Some(session) = self.session.take()
        {
            let _ = tokio::time::timeout(
                Duration::from_millis(100),
                self.request("session/close", json!({"sessionId": session})),
            )
            .await;
        }
        self.effort = None;
        self.config_options = None;
        self.cli
            .stop()
            .await
            .map_err(|_| "runtime_stop_unconfirmed")
    }

    async fn send(&mut self, value: Value) -> Result<(), &'static str> {
        tokio::time::timeout(WRITE_BUDGET, self.cli.send(&value))
            .await
            .map_err(|_| "runtime_protocol_timeout")?
            .map_err(|_| "runtime_disconnected")
    }

    async fn frame(&mut self) -> Result<Value, &'static str> {
        let line = if self.turn.is_some() {
            self.cli.observed_line(FRAME_LIMIT).await?
        } else {
            self.cli
                .line(FRAME_LIMIT)
                .await
                .map_err(|_| "runtime_disconnected")?
        };
        let frame: Value = serde_json::from_slice(&line).map_err(|_| "runtime_invalid_frame")?;
        if frame["jsonrpc"] != "2.0" || !frame.is_object() {
            return Err("runtime_invalid_frame");
        }
        Ok(frame)
    }

    async fn call(&mut self, method: &'static str, params: Value) -> Result<u64, &'static str> {
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or("runtime_message_limit")?;
        let id = self.sequence;
        let start = tokio::time::Instant::now();
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await
            .map_err(|e| {
                if e == "runtime_protocol_timeout" {
                    self.timed_out(method, "write", WRITE_BUDGET, start)
                } else {
                    e
                }
            })?;
        Ok(id)
    }

    async fn call_multimodal(
        &mut self,
        method: &'static str,
        params: Value,
    ) -> Result<u64, &'static str> {
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or("runtime_message_limit")?;
        let id = self.sequence;
        let start = tokio::time::Instant::now();
        let payload = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        self.cli
            .send_with_limit(&payload, MULTIMODAL_FRAME_LIMIT, MULTIMODAL_WRITE_TIMEOUT)
            .await
            .map_err(|err| {
                if err.kind() == std::io::ErrorKind::TimedOut {
                    self.timed_out(method, "write", MULTIMODAL_WRITE_TIMEOUT, start)
                } else if err.to_string().contains("oversize") {
                    "CONVERSATION_ATTACHMENT_TOO_LARGE"
                } else {
                    "runtime_disconnected"
                }
            })?;
        Ok(id)
    }

    async fn request(
        &mut self,
        method: &'static str,
        params: Value,
    ) -> Result<Value, &'static str> {
        let budget = match method {
            "session/load" | "session/resume" | "session/new" => self.session_budget,
            _ => SETUP_BUDGET,
        };
        self.request_within(budget, method, params).await
    }

    async fn request_within(
        &mut self,
        budget: Duration,
        method: &'static str,
        params: Value,
    ) -> Result<Value, &'static str> {
        self.timeout = None;
        let request_start = tokio::time::Instant::now();
        let id = self.call(method, params).await?;
        // Only session opens have a dedicated response window. Preserve the
        // end-to-end deadline for initialize, configuration and close.
        let start = match method {
            "session/load" | "session/resume" | "session/new" => tokio::time::Instant::now(),
            _ => request_start,
        };
        tokio::time::timeout_at(start + budget, async {
            loop {
                let frame = self.frame().await?;
                if frame["method"].is_string() {
                    self.reject_out_of_turn(&frame).await?;
                } else if frame["id"] == id {
                    return result(frame).inspect_err(|code| {
                        super::instance::reject_account(self.account_key.as_deref(), code)
                    });
                } else {
                    return Err("runtime_invalid_frame");
                }
            }
        })
        .await
        .map_err(|_| self.timed_out(method, "response", budget, start))?
    }

    async fn reject_out_of_turn(&mut self, frame: &Value) -> Result<(), &'static str> {
        if !rpc_id(&frame["id"]) {
            return Ok(());
        }
        if frame["method"] == "session/request_permission" {
            self.respond(&AcpPermission::from_request(frame), false, false)
                .await
        } else {
            self.send(json!({"jsonrpc":"2.0","id":frame["id"],"error":{"code":-32601,"message":"Method not supported"}})).await
        }
    }

    pub async fn open(
        &mut self,
        resume: Option<&str>,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<AcpOpened, &'static str> {
        if self.turn.is_some() || self.pending.is_some() || !self.deferred.is_empty() {
            return Err("runtime_invalid_transition");
        }
        if let Some(session) = self.session.as_deref()
            && Some(session) != resume
            && self.can_close()
        {
            let session = session.to_owned();
            self.request("session/close", json!({"sessionId": session}))
                .await?;
            self.forget_session();
        }
        let managed_model =
            super::launch_resources::gateway_model().map(|model| format!("peer-gateway/{model}"));
        let model = managed_model.as_deref().or(model);
        if super::launch_resources::control_endpoint().is_some() && !self.supports_http_mcp() {
            return Err("runtime_control_http_unavailable");
        }
        let base = json!({"cwd":self.cwd,"mcpServers":self.managed_mcp_servers()});
        let (options, resume_diagnostic) = match resume {
            Some(session) if self.session.as_deref() == Some(session) => (None, None),
            Some(session) if self.can_resume() => {
                if safe_id(&json!(session)).is_none() {
                    return Err("runtime_invalid_identity");
                }
                let mut params = base.clone();
                params["sessionId"] = json!(session);
                let method = if self.wire_version == 1 {
                    "session/load"
                } else {
                    "session/resume"
                };
                match self.request(method, params).await {
                    Ok(response) => {
                        if !response["sessionId"].is_null() && response["sessionId"] != session {
                            return Err("runtime_scope_mismatch");
                        }
                        self.session = Some(session.to_owned());
                        (Some(response), None)
                    }
                    Err(
                        reason @ ("runtime_acp_method_unsupported"
                        | "runtime_acp_session_missing"
                        | "runtime_acp_internal_error"
                        | "runtime_acp_request_failed"),
                    ) => (Some(self.new_session(base).await?), Some(reason)),
                    Err(error) => return Err(error),
                }
            }
            previous => {
                let diagnostic = previous.map(|_| "runtime_acp_resume_unsupported");
                (Some(self.new_session(base).await?), diagnostic)
            }
        };
        if let Some(options) = &options {
            self.adopt_session_options(options);
        }
        if let Some(model) = model
            && self.model.as_deref() != Some(model)
        {
            let options = options
                .as_ref()
                .or(self.config_options.as_ref())
                .ok_or("runtime_model_unavailable")?
                .clone();
            if !offered_models(&options)
                .iter()
                .any(|offered| offered.id == model)
            {
                return Err("runtime_model_unavailable");
            }
            let session = self.session.clone().ok_or("runtime_invalid_transition")?;
            if let Some(config_id) =
                model_config(&options).and_then(|option| safe_id(&option["id"]))
            {
                let selection = self
                    .request(
                        "session/set_config_option",
                        json!({"sessionId": session, "configId": config_id, "value": model}),
                    )
                    .await?;
                // Switching models can replace the thought levels and their default.
                if has_config_options(&selection) {
                    self.adopt_session_options(&selection);
                } else {
                    self.model = current_model(&selection);
                }
                if self.model.as_deref() != Some(model) {
                    return Err("runtime_model_unavailable");
                }
            } else {
                // V1 peers that advertised the legacy model catalog acknowledge
                // this operation with an empty result.
                self.request(
                    "session/set_model",
                    json!({"sessionId": session, "modelId": model}),
                )
                .await?;
                self.model = Some(model.to_owned());
            }
        }
        if let Some(requested) = effort
            && self.effort.as_deref() != Some(requested)
        {
            self.apply_effort(requested).await?;
        }
        self.apply_speed().await?;
        super::launch_resources::require_discovery().await?;
        Ok(AcpOpened {
            model: self.model.clone(),
            effort: self.effort.clone(),
            resume_diagnostic,
        })
    }

    fn adopt_session_options(&mut self, options: &Value) {
        self.model = current_model(options);
        if has_config_options(options) {
            self.config_options = Some(options.clone());
            self.effort = current_effort(options);
        } else {
            self.config_options = options["models"]["availableModels"]
                .is_array()
                .then(|| json!({"models": options["models"]}));
            self.effort = None;
        }
    }

    fn forget_session(&mut self) {
        self.session = None;
        self.effort = None;
        self.config_options = None;
    }

    async fn apply_speed(&mut self) -> Result<(), &'static str> {
        let Some(speed) = self.config_options.as_ref().and_then(speed_option) else {
            return Ok(());
        };
        let desired = if self.fast_mode {
            speed.fast
        } else {
            speed.standard
        };
        if speed.current == desired {
            return Ok(());
        }
        let session = self.session.clone().ok_or("runtime_invalid_transition")?;
        let result = self
            .request(
                "session/set_config_option",
                json!({"sessionId":session,"configId":speed.id,"value":desired}),
            )
            .await?;
        if speed_option(&result).is_none_or(|next| next.id != speed.id || next.current != desired) {
            return Err("runtime_speed_unconfirmed");
        }
        self.adopt_session_options(&result);
        Ok(())
    }

    async fn apply_effort(&mut self, requested: &str) -> Result<(), &'static str> {
        let prepared = self.config_options.as_ref().and_then(|options| {
            let config_id = effort_config(options).and_then(|option| safe_id(&option["id"]));
            config_id.filter(|_| offered_efforts(options).iter().any(|id| id == requested))
        });
        let Some(config_id) = prepared else {
            return Err("runtime_effort_unavailable");
        };
        let session = self.session.clone().ok_or("runtime_invalid_transition")?;
        let selection = self
            .request(
                "session/set_config_option",
                json!({"sessionId": session, "configId": config_id, "value": requested}),
            )
            .await?;
        if has_config_options(&selection) {
            self.adopt_session_options(&selection);
            if current_effort(&selection).as_deref() != Some(requested) {
                return Err("runtime_effort_unavailable");
            }
        } else {
            self.effort = Some(requested.to_owned());
        }
        Ok(())
    }

    async fn new_session(&mut self, params: Value) -> Result<Value, &'static str> {
        let response = self.request("session/new", params).await?;
        self.session = Some(safe_id(&response["sessionId"]).ok_or("runtime_invalid_identity")?);
        Ok(response)
    }

    pub async fn start(
        &mut self,
        identity: RuntimeFrozenIdentity,
        transcript: HarnessTranscript,
        input: &str,
        images: &[ExternalImageAttachment],
    ) -> Result<(), &'static str> {
        if self.turn.is_some() || self.pending.is_some() || input.len() > FRAME_LIMIT / 8 {
            return Err("runtime_invalid_transition");
        }
        if !images.is_empty() && !self.supports_image_prompt() {
            return Err("CONVERSATION_RUNTIME_IMAGE_UNSUPPORTED");
        }
        let session = self
            .session
            .as_deref()
            .ok_or("runtime_invalid_transition")?;
        let prompt_blocks = if images.is_empty() {
            vec![json!({"type":"text","text":input})]
        } else {
            let mut blocks = Vec::with_capacity(images.len() + 1);
            for image in images {
                blocks.push(json!({
                    "type": "image",
                    "mimeType": image.mime_type,
                    "data": image.base64(),
                }));
            }
            if !input.trim().is_empty() {
                blocks.push(json!({"type":"text","text":input}));
            }
            blocks
        };
        let mut params = json!({"sessionId":session,"prompt":prompt_blocks});
        if self.wire_version == 2 {
            params["idempotencyKey"] = json!(identity.attempt_id);
        }
        // Keep the frozen identity immutable after `freeze()` so `transcript.receipt()`
        // always matches `last_frozen` even when speed negotiation differs (r45 Chain B).
        transcript.begin(&identity, session)?;
        self.prompt_rpc_error_code = None;
        self.usage_fields = json!({});
        // Record dispatch before the interruptible write. A partially sent
        // prompt never returns this connection to the idle pool.
        self.turn = Some(Turn {
            request_id: self.sequence + 1,
            acknowledged: false,
            running: false,
            terminal: None,
            keep_process: true,
            seen_approvals: HashSet::new(),
            identity,
            transcript,
        });
        if images.is_empty() {
            self.call("session/prompt", params).await?;
        } else {
            self.call_multimodal("session/prompt", params).await?;
        }
        Ok(())
    }

    pub async fn next(&mut self) -> Result<AcpEvent, &'static str> {
        loop {
            let frame = match self.deferred.pop_front() {
                Some(frame) => frame,
                None => self.frame().await?,
            };
            if let Some(event) = self.translate(frame).await? {
                return Ok(event);
            }
        }
    }

    async fn translate(&mut self, frame: Value) -> Result<Option<AcpEvent>, &'static str> {
        if frame["method"] == "$/cancel_request" {
            let cancelled = self
                .pending
                .as_ref()
                .is_some_and(|pending| pending.rpc_id == frame["params"]["requestId"]);
            if cancelled {
                self.resolve_permission(false, true).await?;
            }
            return Ok(None);
        }
        let current = self
            .session
            .as_deref()
            .ok_or("runtime_invalid_transition")?;
        let turn = self.turn.as_mut().ok_or("runtime_invalid_transition")?;
        if !frame["method"].is_string() {
            if frame["id"] != turn.request_id || turn.acknowledged {
                return Err("runtime_invalid_frame");
            }
            self.prompt_rpc_error_code = frame["error"]["code"].as_i64();
            let reply = result(frame).inspect_err(|code| {
                super::instance::reject_account(self.account_key.as_deref(), code)
            })?;
            if !reply["error"].is_null() {
                return Err("runtime_invalid_frame");
            }
            merge_usage(&mut self.usage_fields, &reply);
            if self.wire_version == 1 {
                turn.terminal = Some(
                    reply["stopReason"]
                        .as_str()
                        .ok_or("runtime_invalid_frame")?
                        .to_owned(),
                );
            } else if safe_id(&reply["messageId"]).is_none() {
                return Err("runtime_invalid_frame");
            }
            turn.acknowledged = true;
            return self.complete();
        }
        let params = &frame["params"];
        let same_session = params["sessionId"] == current;
        if frame["method"] == "session/request_permission"
            && rpc_id(&frame["id"])
            && same_session
            && self.pending.is_none()
            && turn.seen_approvals.insert(frame["id"].to_string())
        {
            let request = AcpPermission::from_request(&frame);
            self.pending = Some(request.clone());
            return Ok(Some(AcpEvent::Permission(request)));
        }
        if frame["method"] != "session/update" || rpc_id(&frame["id"]) || !same_session {
            self.reject_out_of_turn(&frame).await?;
            return Ok(None);
        }
        let update = &params["update"];
        if update["sessionUpdate"] == "usage_update" {
            merge_usage(&mut self.usage_fields, update);
        }
        let event = match update["sessionUpdate"].as_str() {
            Some("agent_message_chunk") => text_update(update).map(AcpEvent::Text),
            Some("agent_thought_chunk") => text_update(update).map(AcpEvent::Thought),
            Some("tool_call" | "tool_call_update") => {
                safe_id(&update["toolCallId"]).map(|id| AcpEvent::Tool {
                    id,
                    update: update.clone(),
                })
            }
            Some("usage_update") => update["used"]
                .as_u64()
                .zip(update["size"].as_u64())
                .map(|(used, size)| AcpEvent::Usage { used, size })
                .or_else(|| {
                    self.usage_fields
                        .as_object()
                        .is_some_and(|m| !m.is_empty())
                        .then_some(AcpEvent::UsageChanged)
                }),
            Some("state_update") if self.wire_version == 2 => {
                turn.keep_process &= !update["background"]
                    .as_array()
                    .is_some_and(|work| !work.is_empty());
                match update["state"].as_str() {
                    Some("running" | "requires_action") => turn.running = true,
                    Some("idle") if turn.running => {
                        if turn.terminal.is_some() || !update["error"].is_null() {
                            return Err("runtime_invalid_frame");
                        }
                        turn.terminal = Some(
                            update["stopReason"]
                                .as_str()
                                .unwrap_or("unknown")
                                .to_owned(),
                        );
                        return self.complete();
                    }
                    _ => {}
                }
                None
            }
            _ => None,
        };
        Ok(event)
    }

    fn complete(&mut self) -> Result<Option<AcpEvent>, &'static str> {
        let Some(turn) = self.turn.as_mut() else {
            return Ok(None);
        };
        if !turn.acknowledged || turn.terminal.is_none() || self.pending.is_some() {
            return Ok(None);
        }
        let turn = self.turn.take().expect("active turn");
        let session = self
            .session
            .as_deref()
            .ok_or("runtime_invalid_transition")?;
        let reason = turn.terminal.expect("settled ACP turn");
        let status = match reason.as_str() {
            "end_turn" => "completed",
            "cancelled" => "interrupted",
            _ => "failed",
        };
        settle_observed(
            &turn.transcript,
            &turn.identity,
            session,
            &self.usage_fields,
        )?;
        turn.transcript.finish(&turn.identity, status, session)?;
        if !turn.keep_process {
            self.forget_session();
        }
        Ok(Some(AcpEvent::Completed { reason }))
    }

    async fn respond(
        &mut self,
        permission: &AcpPermission,
        allow: bool,
        cancelled: bool,
    ) -> Result<(), &'static str> {
        let outcome = permission.outcome_body(allow, cancelled, false);
        self.send(json!({"jsonrpc":"2.0","id":permission.rpc_id,"result":{"outcome":outcome}}))
            .await
    }

    pub async fn resolve_permission(
        &mut self,
        allow: bool,
        cancelled: bool,
    ) -> Result<(), &'static str> {
        let request = self.pending.take().ok_or("runtime_approval_missing")?;
        self.respond(&request, allow, cancelled).await
    }

    pub(super) async fn waiting_for_permission(&mut self) -> Result<(), &'static str> {
        loop {
            let frame = self.frame().await?;
            if frame["method"] == "$/cancel_request"
                && self
                    .pending
                    .as_ref()
                    .is_some_and(|request| request.rpc_id == frame["params"]["requestId"])
            {
                return Ok(());
            }
            if frame["method"] == "session/update"
                && !rpc_id(&frame["id"])
                && self.deferred.len() < 16
                && !(frame["params"]["update"]["sessionUpdate"] == "state_update"
                    && frame["params"]["update"]["state"] == "idle")
            {
                self.deferred.push_back(frame);
            } else {
                return Err("runtime_approval_interleaved");
            }
        }
    }

    pub async fn cancel(&mut self) -> Result<(), &'static str> {
        if self.turn.is_none() {
            return Ok(());
        }
        let cancelled = tokio::time::timeout(CANCEL_BUDGET, async {
            let session = self
                .session
                .as_deref()
                .ok_or("runtime_invalid_transition")?;
            self.send(
                json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":session}}),
            )
            .await?;
            if self.pending.is_some() {
                self.resolve_permission(false, true).await?;
            }
            loop {
                match self.next().await? {
                    AcpEvent::Completed { .. } => return Ok::<_, &'static str>(()),
                    AcpEvent::Permission(_) => self.resolve_permission(false, true).await?,
                    _ => {}
                }
            }
        })
        .await;
        if !matches!(cancelled, Ok(Ok(()))) {
            self.stop().await?;
            if let Some(turn) = self.turn.take() {
                let session = self
                    .session
                    .as_deref()
                    .ok_or("runtime_invalid_transition")?;
                if turn.acknowledged
                    || turn.running
                    || self.usage_fields.as_object().is_some_and(|o| !o.is_empty())
                {
                    settle_observed(
                        &turn.transcript,
                        &turn.identity,
                        session,
                        &self.usage_fields,
                    )?;
                }
                turn.transcript
                    .finish(&turn.identity, "interrupted", session)?;
            }
            self.forget_session();
        }
        Ok(())
    }
}

fn rpc_id(value: &Value) -> bool {
    value.is_i64() || value.is_u64() || value.as_str().is_some_and(|id| id.len() <= 256)
}

fn safe_id(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|id| {
            !id.is_empty()
                && id.len() <= 256
                && !id.chars().any(char::is_control)
                && !contains_secret(id)
        })
        .map(str::to_owned)
}

fn has_config_options(options: &Value) -> bool {
    options.get("configOptions").is_some_and(Value::is_array)
}

fn select_option(option: &Value) -> bool {
    option["type"] == "select" || (option.get("type").is_none() && option["options"].is_array())
}

fn field_eq(option: &Value, field: &str, expected: &str) -> bool {
    option[field]
        .as_str()
        .is_some_and(|value| value.eq_ignore_ascii_case(expected))
}

struct SpeedOption {
    id: String,
    fast: String,
    standard: String,
    current: String,
}

fn speed_option(options: &Value) -> Option<SpeedOption> {
    options["configOptions"]
        .as_array()?
        .iter()
        .filter(|row| {
            select_option(row)
                && (field_eq(row, "category", "speed")
                    || ["speed", "fast_mode", "service_tier"]
                        .iter()
                        .any(|key| field_eq(row, "id", key)))
        })
        .find_map(|row| {
            let id = safe_id(&row["id"])?;
            let current = safe_id(&row["currentValue"])?;
            let values = row["options"]
                .as_array()?
                .iter()
                .flat_map(|o| {
                    o["options"]
                        .as_array()
                        .map_or_else(|| std::slice::from_ref(o), Vec::as_slice)
                })
                .filter_map(|v| safe_id(&v["value"]))
                .collect::<Vec<_>>();
            let find = |keys: &[&str]| {
                values
                    .iter()
                    .find(|s| keys.iter().any(|k| s.eq_ignore_ascii_case(k)))
                    .cloned()
            };
            let binary = field_eq(row, "id", "fast_mode");
            let fast = find(if binary {
                &["fast", "priority", "true", "on"]
            } else {
                &["fast", "priority"]
            })?;
            let standard = find(if binary {
                &["default", "standard", "normal", "off", "false"]
            } else {
                &["default", "standard", "normal"]
            })?;
            (current == fast || current == standard).then_some(SpeedOption {
                id,
                fast,
                standard,
                current,
            })
        })
}

fn effort_config(options: &Value) -> Option<&Value> {
    let selects = options["configOptions"]
        .as_array()?
        .iter()
        .filter(|option| select_option(option));
    let selects: Vec<&Value> = selects.collect();
    if let Some(official) = selects
        .iter()
        .copied()
        .find(|option| field_eq(option, "category", "thought_level"))
    {
        return Some(official);
    }
    selects.into_iter().find(|option| {
        ["reasoning_effort", "reasoning", "effort", "thinking_level"]
            .iter()
            .any(|name| field_eq(option, "category", name))
            || [
                "thought_level",
                "reasoning_effort",
                "thinking_level",
                "effort",
                "reasoning",
            ]
            .iter()
            .any(|name| field_eq(option, "id", name))
    })
}

fn current_effort(options: &Value) -> Option<String> {
    effort_config(options).and_then(|option| safe_id(&option["currentValue"]))
}

fn offered_efforts(options: &Value) -> Vec<String> {
    let Some(config) = effort_config(options) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut choices = Vec::new();
    let mut add = |value: &Value| {
        if let Some(id) = safe_id(value)
            && (RuntimeBinding {
                effort: Some(id.clone()),
                ..RuntimeBinding::default()
            })
            .validate()
            .is_ok()
            && seen.insert(id.clone())
            && choices.len() < 64
        {
            choices.push(id);
        }
    };
    add(&config["currentValue"]);
    for option in config["options"].as_array().into_iter().flatten() {
        if let Some(group) = option["options"].as_array() {
            for nested in group {
                add(&nested["value"]);
            }
        } else {
            add(&option["value"]);
        }
    }
    sort_reasoning_efforts(choices)
}

fn model_config(options: &Value) -> Option<&Value> {
    options["configOptions"].as_array()?.iter().find(|option| {
        option["type"] == "select" && (option["id"] == "model" || option["category"] == "model")
    })
}

fn current_model(options: &Value) -> Option<String> {
    model_config(options)
        .and_then(|option| safe_id(&option["currentValue"]))
        .or_else(|| safe_id(&options["models"]["currentModelId"]))
}

fn option_label<'a>(option: &'a Value, fallback: &'a Value) -> &'a Value {
    if option.get("name").is_some_and(Value::is_string) {
        &option["name"]
    } else if option.get("label").is_some_and(Value::is_string) {
        &option["label"]
    } else {
        fallback
    }
}

fn offered_models(options: &Value) -> Vec<OfferedModel> {
    let mut seen = HashSet::new();
    let mut choices = Vec::new();
    let mut add = |value: &Value, label: &Value| {
        let Some(id) = safe_id(value) else {
            return;
        };
        if (RuntimeBinding {
            model: Some(id.clone()),
            ..RuntimeBinding::default()
        })
        .validate()
        .is_err()
            || !seen.insert(id.clone())
            || choices.len() >= 256
        {
            return;
        }
        let label = safe_label(label).unwrap_or_else(|| id.clone());
        choices.push(OfferedModel { id, label });
    };
    if let Some(config) = model_config(options) {
        for option in config["options"].as_array().into_iter().flatten() {
            if let Some(group) = option["options"].as_array() {
                for nested in group {
                    add(&nested["value"], option_label(nested, &nested["value"]));
                }
            } else {
                add(&option["value"], option_label(option, &option["value"]));
            }
        }
        add(&config["currentValue"], &config["currentValue"]);
    } else {
        let models = &options["models"];
        for model in models["availableModels"].as_array().into_iter().flatten() {
            let id = if model.get("modelId").is_some_and(Value::is_string) {
                &model["modelId"]
            } else {
                &model["id"]
            };
            add(id, option_label(model, id));
        }
        add(&models["currentModelId"], &models["currentModelId"]);
    }
    choices
}

fn safe_label(value: &Value) -> Option<String> {
    let text = value.as_str()?.trim();
    if text.is_empty()
        || text.len() > 256
        || text.chars().any(char::is_control)
        || contains_secret(text)
    {
        None
    } else {
        Some(text.to_owned())
    }
}

fn result(frame: Value) -> Result<Value, &'static str> {
    let message = frame["error"]["message"].as_str().unwrap_or("");
    if frame["error"]["code"].as_i64() == Some(-32603) {
        return Err("runtime_acp_internal_error");
    }
    if message
        .to_ascii_lowercase()
        .contains("authentication required")
    {
        return Err("runtime_acp_auth_required");
    }
    match frame["error"]["code"].as_i64() {
        Some(-32601) => Err("runtime_acp_method_unsupported"),
        Some(-32000) => Err("runtime_acp_auth_required"),
        Some(-32002) => Err("runtime_acp_session_missing"),
        Some(_) => Err("runtime_acp_request_failed"),
        None => frame
            .get("result")
            .filter(|value| value.is_object() && frame.get("error").is_none())
            .cloned()
            .ok_or("runtime_invalid_frame"),
    }
}

fn text_update(update: &Value) -> Option<String> {
    (update["content"]["type"] == "text").then_some(())?;
    Some(update["content"]["text"].as_str()?.to_owned())
}

// These are successive snapshots, never deltas. Preserve absence in the
// display record, especially for an engine which reports only window size.
fn merge_usage(out: &mut Value, frame: &Value) {
    for data in [frame, &frame["_meta"]["usage"], &frame["usage"]] {
        for aliases in [
            &["inputTokens", "input_tokens"][..],
            &["outputTokens", "output_tokens"],
            &[
                "cacheReadTokens",
                "cachedReadTokens",
                "cached_read_tokens",
                "cache_read_input_tokens",
                "cachedInputTokens",
                "cache_read_tokens",
            ],
            &[
                "cacheWriteTokens",
                "cachedWriteTokens",
                "cached_write_tokens",
                "cache_creation_input_tokens",
                "cache_write_tokens",
            ],
            &["thoughtTokens", "thought_tokens"],
            &["totalTokens", "total_tokens"],
            &["providerRequestCount", "provider_request_count"],
        ] {
            if let Some(n) = aliases.iter().find_map(|k| data[*k].as_u64()) {
                out[aliases[0]] = json!(n);
            }
        }
        let cost = &data["cost"];
        let raw = cost.get("amount").unwrap_or(cost);
        if !cost.is_null() {
            for key in ["estimatedCost", "currency", "cost", "costSource"] {
                out.as_object_mut().unwrap().remove(key);
            }
            if let Some(amount) = raw
                .as_number()
                .and_then(peer_protocol::DecimalAmount::from_number)
                .or_else(|| raw.as_str().and_then(peer_protocol::DecimalAmount::parse))
                && let Some(unit) = cost
                    .get("currency")
                    .unwrap_or(&data["currency"])
                    .as_str()
                    .filter(|s| peer_protocol::model_pricing::valid_currency(s))
            {
                out["estimatedCost"] = json!(amount);
                out["currency"] = json!(unit);
                out["costSource"] = json!("engine_reported");
            }
        }
    }
}
// One terminal observation per prompt. Never convert context occupancy
// (used/size) to spending or sum cumulative usage_update snapshots.
fn settle_observed(
    transcript: &HarnessTranscript,
    identity: &RuntimeFrozenIdentity,
    session: &str,
    fields: &Value,
) -> Result<(), &'static str> {
    // An acknowledged prompt may carry a total only, or no token
    // accounting at all. Preserve that distinction on the ledger.
    let Some(mut usage) = reported_usage(fields) else {
        let usage = RuntimeTurnUsage {
            provider_request_count: fields["providerRequestCount"].as_u64().unwrap_or_default(),
            amounts: UsageAmounts {
                total_tokens: fields["totalTokens"].as_u64().unwrap_or_default(),
                ..Default::default()
            },
            request_breakdown: Vec::new(),
        };
        return transcript.settle_external(identity, session, None, &usage, fields);
    };
    let a = &mut usage.amounts;
    let Some(io) = a.input_tokens.checked_add(a.output_tokens) else {
        return Ok(());
    };
    let Some(cached) = a.cache_read_tokens.checked_add(a.cache_write_tokens) else {
        return Ok(());
    };
    if a.total_tokens == io && cached <= a.input_tokens {
        // Explicit totals can report inclusive input. Store disjoint buckets.
        a.input_tokens -= cached;
    } else if io.checked_add(cached) != Some(a.total_tokens) {
        return Ok(());
    }
    if a.total_tokens == 0 && usage.provider_request_count == 0 && fields["estimatedCost"].is_null()
    {
        return Ok(());
    }
    transcript.settle_external(identity, session, None, &usage, fields)
}

fn reported_usage(usage: &Value) -> Option<RuntimeTurnUsage> {
    let input = usage["inputTokens"].as_u64()?;
    let output = usage["outputTokens"].as_u64()?;
    let read = usage["cacheReadTokens"].as_u64().unwrap_or_default();
    let write = usage["cacheWriteTokens"].as_u64().unwrap_or_default();
    Some(RuntimeTurnUsage {
        amounts: super::turn::amounts(
            peer_protocol::driver_ir::UsageAccountingMode::SeparateCache,
            input,
            output,
            read,
            write,
        )
        .map(|mut a| {
            if let Some(total) = usage["totalTokens"].as_u64() {
                a.total_tokens = total;
            }
            a
        })?,
        provider_request_count: usage["providerRequestCount"].as_u64().unwrap_or_default(),
        request_breakdown: Vec::new(),
    })
}
#[test]
fn acp_usage_snapshot_preserves_absence_and_aliases() {
    let mut d = json!({});
    merge_usage(&mut d, &json!({"used":200,"size":500}));
    assert_eq!(d, json!({}));
    assert!(reported_usage(&d).is_none());
    merge_usage(
        &mut d,
        &json!({"usage":{"inputTokens":40,"outputTokens":6,"cachedReadTokens":60}}),
    );
    assert_eq!(reported_usage(&d).unwrap().amounts.cache_read_tokens, 60);
    merge_usage(
        &mut d,
        &json!({"_meta":{"usage":{"cached_read_tokens":0,"cachedWriteTokens":2,"thoughtTokens":3,"totalTokens":51,"cost":{"amount":0.02,"currency":"USD"}}}}),
    );
    assert_eq!(d["cacheReadTokens"], 0);
    assert_eq!(d["totalTokens"], 51);
    assert_eq!(d["estimatedCost"], "0.02");
    merge_usage(&mut d, &json!({"cost":"1.234"}));
    assert!(d.get("currency").is_none() && d.get("estimatedCost").is_none());
    merge_usage(&mut d, &json!({"cost":{"amount":"0","currency":"EUR"}}));
    assert_eq!(d["estimatedCost"], "0");
}

/// The project host may return a lease to the pool only after a confirmed end.
pub struct AcpLease(Lease);

impl AcpLease {
    pub fn driver(&mut self) -> &mut GenericAcpClientDriver {
        match self.0.process() {
            Process::Acp(driver) => driver,
            _ => unreachable!("ACP pool key returned another transport"),
        }
    }

    pub async fn finish(mut self, reusable: bool) -> Result<(), &'static str> {
        let driver = self.driver();
        let reusable = reusable
            && super::launch_resources::managed_launch_id().is_none()
            && driver.turn.is_none()
            && driver.session.is_some()
            && driver.pending.is_none()
            && driver.deferred.is_empty();
        self.0.finish(reusable).await
    }

    pub async fn acquire(
        home: &Path,
        cwd: &Path,
        instance: &FrozenRuntimeInstance,
        binding: &peer_protocol::runtime_harness::RuntimeBinding,
    ) -> Result<Self, &'static str> {
        Self::acquire_observed(home, cwd, instance, binding, false, &mut None).await
    }

    pub async fn acquire_observed(
        home: &Path,
        cwd: &Path,
        instance: &FrozenRuntimeInstance,
        binding: &peer_protocol::runtime_harness::RuntimeBinding,
        fresh: bool,
        timeout: &mut Option<AcpTimeout>,
    ) -> Result<Self, &'static str> {
        let cwd = cwd.canonicalize().map_err(|_| "runtime_scope_mismatch")?;
        binding.validate()?;
        if binding.kind != instance.kind()
            || !instance.instance.settings.enabled
            || binding.profile_override.is_some()
            || binding.acp_product_id.as_deref() != Some(&instance.manifest().id)
        {
            return Err("runtime_instance_manifest_mismatch");
        }
        if !cfg!(any(target_os = "macos", target_os = "linux", windows)) {
            return Err("runtime_process_tree_containment_unavailable");
        }
        let manifest = instance.manifest();
        if !manifest.capabilities.direct_chat || !manifest.capabilities.mid_turn_cancel {
            return Err("runtime_acp_policy_unverified");
        }
        let launch = super::instance::resolve_instance(instance).await?;
        let settings = &instance.instance.settings;
        let fingerprint = super::instance::launch_fingerprint(
            instance,
            &launch,
            json!(super::launch_resources::managed_launch_id()),
        )?;
        let key = LaunchKey::new(home, instance, &cwd, fingerprint);
        let ttl = Duration::from_secs(u64::from(settings.idle_release_minutes) * 60);
        let args = super::instance::acp_args(instance, &launch);
        let lease = RuntimePool::global()
            .acquire_with_reuse(key, instance.revision, ttl, !fresh, async move || {
                let dir = tempfile::tempdir().map_err(|_| "runtime_probe_directory")?;
                let probe = super::instance::resolve_instance(instance).await?;
                let probed =
                    super::instance::probe_version(manifest, &probe, dir.path(), &[]).await;
                if let Err(code) = &probed
                    && !super::instance::acp_soft_version_error(code)
                {
                    return Err(*code);
                }
                if probe.program != launch.program {
                    return Err("runtime_launch_changed");
                }
                #[cfg(windows)]
                let executable = probe.script.as_ref().unwrap_or(&probe.program);
                #[cfg(unix)]
                let executable = probe.program.as_path();
                let mut driver = GenericAcpClientDriver::connect_observed(
                    manifest, &launch, &args, &cwd, false, timeout,
                )
                .await?;
                let version = super::instance::acp_release_after_probe(
                    manifest,
                    probed,
                    executable,
                    driver.agent_version(),
                );
                let version = match version {
                    Ok(version) => version,
                    Err(error) => {
                        let _ = driver.stop().await;
                        return Err(error);
                    }
                };
                if let Err(error) =
                    super::instance::acp_policy_admitted(manifest, &driver, &version)
                {
                    let _ = driver.stop().await;
                    return Err(error);
                }
                Ok(Process::Acp(Box::new(driver)))
            })
            .await?;
        let mut client = Self(lease);
        client.driver().account_key = super::instance::auth_key(instance);
        client.driver().fast_mode = binding.fast_mode.unwrap_or_default();
        Ok(client)
    }
}

#[path = "acp_approval.rs"]
mod approval;
pub use approval::AcpApprovalBridge;
#[cfg(test)]
pub(crate) use approval::{acp_test_admit, evaluate_for_test as acp_test_evaluate};

#[cfg(all(test, unix))]
#[path = "acp_tests.rs"]
pub(super) mod tests;

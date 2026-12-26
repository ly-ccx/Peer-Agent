use super::{
    cli_resolve::ResolvedLaunch,
    process::{ManagedCli, PROBE_CLEANUP_BUDGET},
};
use peer_protocol::model_routing::{RoutingRuntimeModel, sort_reasoning_efforts};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

#[derive(Debug, Default)]
pub(super) struct CodexModels {
    pub models: Vec<String>,
    pub shared_efforts: Vec<String>,
    pub routing_models: Vec<RoutingRuntimeModel>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelPage {
    data: Vec<CatalogModel>,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogModel {
    #[serde(default)]
    service_tiers: Vec<Value>,
    #[serde(default)]
    additional_speed_tiers: Vec<String>,
    model: String,
    hidden: bool,
    #[serde(default)]
    input_modalities: Vec<String>,
    #[serde(default)]
    default_reasoning_effort: Option<String>,
    supported_reasoning_efforts: Vec<EffortOption>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EffortOption {
    reasoning_effort: String,
}

pub(super) async fn handshake(
    launch: &ResolvedLaunch,
    dir: &Path,
) -> Result<CodexModels, &'static str> {
    let mut driver = CodexAppServerHarness::connect(launch, dir, dir).await?;
    // A cold authenticated app-server may fetch its catalog upstream before responding.
    let models = tokio::time::timeout(Duration::from_secs(12), driver.models())
        .await
        .unwrap_or(Err("runtime_model_catalog_timeout"));
    driver
        .cli
        .stop_with_budget(PROBE_CLEANUP_BUDGET)
        .await
        .map_err(|_| "runtime_stop_unconfirmed")?;
    models
}

pub(super) async fn inspect(
    launch: &ResolvedLaunch,
    dir: &Path,
) -> Result<
    (
        CodexModels,
        peer_protocol::runtime_harness::RuntimeCapabilities,
    ),
    &'static str,
> {
    let (handshake, schema) = tokio::join!(handshake(launch, dir), schema_and_speed(launch, dir));
    let (caps, one_turn_tier) = schema?;
    let mut catalog = handshake?;
    for model in &mut catalog.routing_models {
        model.supports_fast_mode &= one_turn_tier;
    }
    Ok((catalog, caps))
}

async fn initialize(cli: &mut ManagedCli) -> Result<(), &'static str> {
    let result = tokio::time::timeout(std::time::Duration::from_millis(2_500), async {
        cli.send(&json!({"id":1,"jsonrpc":"2.0","method":"initialize","params":{
            "clientInfo":{"name":"peer-core","version":env!("CARGO_PKG_VERSION")},"capabilities":{}
        }})).await.ok()?;
        let reply: Value = serde_json::from_slice(&cli.line(64 * 1024).await.ok()?).ok()?;
        if reply["id"] != 1 || !reply["result"]["userAgent"].is_string() {
            return None;
        }
        cli.send(&json!({"jsonrpc":"2.0","method":"initialized"}))
            .await
            .ok()?;
        Some(())
    })
    .await;
    result
        .map_err(|_| "runtime_probe_timeout")?
        .ok_or("runtime_handshake_failed")
}

pub(super) async fn schema(
    launch: &ResolvedLaunch,
    dir: &Path,
) -> Result<peer_protocol::runtime_harness::RuntimeCapabilities, &'static str> {
    schema_and_speed(launch, dir).await.map(|(caps, _)| caps)
}

async fn schema_and_speed(
    launch: &ResolvedLaunch,
    dir: &Path,
) -> Result<(peer_protocol::runtime_harness::RuntimeCapabilities, bool), &'static str> {
    use peer_protocol::runtime_harness::{ApprovalBridge, QuotaSource, RuntimeCapabilities};
    let output = dir.join("schema");
    std::fs::create_dir(&output).map_err(|_| "runtime_probe_directory")?;
    ManagedCli::collect(
        launch,
        &["app-server", "generate-json-schema", "--out", "schema"],
        dir,
        std::time::Duration::from_millis(3_000),
        1024,
        "runtime_schema_unavailable",
        super::process::CliEnvironment::Native,
    )
    .await?;
    let read_schema = |filename: &str| -> Option<Value> {
        let path = if filename.contains("RequestApprovalParams") {
            output.join(filename)
        } else {
            output.join("v2").join(filename)
        };
        let meta = path.symlink_metadata().ok()?;
        if !meta.is_file() || meta.len() > 512 * 1024 {
            return None;
        }
        std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
    };
    let verified = |filename: &str, required: &[&str]| {
        let Some(doc) = read_schema(filename) else {
            return false;
        };
        required
            .iter()
            .all(|field| doc["properties"].get(field).is_some())
    };
    let Some(turn_start_doc) = read_schema("TurnStartParams.json") else {
        return Err("runtime_schema_incompatible");
    };
    if !verified(
        "ThreadStartParams.json",
        &[
            "cwd",
            "model",
            "sandbox",
            "approvalPolicy",
            "approvalsReviewer",
        ],
    ) || !["threadId", "input", "model", "effort"]
        .iter()
        .all(|field| turn_start_doc["properties"].get(field).is_some())
    {
        return Err("runtime_schema_incompatible");
    }
    let supports_image_input = schema_supports_image_user_input(&turn_start_doc);
    Ok((
        RuntimeCapabilities {
            supports_direct_chat: true,
            supports_persistent_thread: verified(
                "ThreadResumeParams.json",
                &[
                    "threadId",
                    "cwd",
                    "sandbox",
                    "approvalPolicy",
                    "approvalsReviewer",
                ],
            ),
            supports_resume: verified(
                "ThreadResumeParams.json",
                &[
                    "threadId",
                    "cwd",
                    "sandbox",
                    "approvalPolicy",
                    "approvalsReviewer",
                ],
            ),
            supports_mid_turn_steer: verified("TurnSteerParams.json", &["expectedTurnId", "input"]),
            supports_approval_bridge: if verified(
                "CommandExecutionRequestApprovalParams.json",
                &["itemId", "threadId", "turnId"],
            ) && verified(
                "FileChangeRequestApprovalParams.json",
                &["itemId", "threadId", "turnId"],
            ) {
                ApprovalBridge::Callback
            } else {
                ApprovalBridge::ReadOnly
            },
            supports_cancel: verified("TurnInterruptParams.json", &["threadId", "turnId"]),
            supports_mcp_passthrough: false,
            supports_browser_native: false,
            supports_pre_dispatch_round_limit: false,
            supports_process_tree_containment: cfg!(any(
                windows,
                target_os = "macos",
                target_os = "linux"
            )),
            supports_image_input: Some(supports_image_input),
            quota_source: QuotaSource::Combined,
            models: vec![],
            efforts: vec![],
        },
        turn_start_doc["properties"]
            .get("serviceTierForTurn")
            .is_some(),
    ))
}

fn schema_supports_image_user_input(doc: &Value) -> bool {
    let Some(user_input) = doc.pointer("/definitions/UserInput") else {
        return false;
    };
    let variants = user_input["oneOf"]
        .as_array()
        .or_else(|| user_input["anyOf"].as_array());
    let Some(variants) = variants else {
        return false;
    };
    variants.iter().any(|variant| {
        variant
            .pointer("/properties/type/enum")
            .and_then(Value::as_array)
            .is_some_and(|kinds| {
                kinds
                    .iter()
                    .any(|kind| matches!(kind.as_str(), Some("localImage" | "image")))
            })
    })
}

use super::HarnessRuntime;
use peer_protocol::{
    LocalAccessLevel, RuntimeTurnUsage, UsageAmounts, runtime_harness::RuntimeFrozenIdentity,
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::PathBuf,
    time::{Duration, Instant},
};

pub enum CodexOperation<'a> {
    Open {
        model: Option<String>,
        resume: Option<String>,
    },
    Start {
        identity: Box<RuntimeFrozenIdentity>,
        transcript: Box<super::HarnessTranscript>,
        input: String,
        images: Vec<super::ExternalImageAttachment>,
    },
    Steer(String),
    SteerWithImages {
        input: String,
        images: Vec<super::ExternalImageAttachment>,
    },
    Interrupt,
    Next,
    /// Only a trusted host can answer a live, exact item ticket. Session-wide
    /// permission and exec-policy modifications are never sent on this port.
    Decide {
        ticket: uuid::Uuid,
        approval: Option<super::HarnessApproval<'a>>,
        checkout: Option<Box<super::WorkerCheckout>>,
    },
    Close,
}

#[derive(Debug, PartialEq)]
pub enum CodexObservation {
    Thread {
        id: String,
        model: String,
        effort: Option<String>,
        replaced_thread: Option<String>,
    },
    Turn(String),
    Delta(String),
    ReasoningSummaryDelta {
        item_id: String,
        summary_index: u64,
        delta: String,
    },
    WorkOutputDelta {
        item_id: String,
        kind: CodexWorkKind,
        delta: String,
    },
    Item {
        completed: bool,
        item: Value,
    },
    Approval {
        ticket: uuid::Uuid,
        method: String,
        item: Value,
        params: Value,
    },
    Usage(Value),
    RateLimits(Value),
    Completed {
        attempt: String,
        status: String,
        failure: Option<CodexTurnFailure>,
        usage: Option<Value>,
    },
    Ack,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CodexWorkKind {
    Command,
    FileChange,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CodexTurnFailure {
    Unauthorized,
    UsageLimit,
    RateLimit,
    Other,
}

impl CodexTurnFailure {
    fn from_wire(error: &Value) -> Self {
        let info = &error["codexErrorInfo"];
        match info.as_str() {
            Some("unauthorized") => Self::Unauthorized,
            Some(
                "usageLimitExceeded"
                | "sessionBudgetExceeded"
                | "apiKeySpendLimitExceeded"
                | "projectSpendLimitExceeded"
                | "organizationSpendLimitExceeded",
            ) => Self::UsageLimit,
            Some("rateLimitExceeded") => Self::RateLimit,
            _ if info["httpConnectionFailed"]["httpStatusCode"].as_u64() == Some(401) => {
                Self::Unauthorized
            }
            _ if info["httpConnectionFailed"]["httpStatusCode"].as_u64() == Some(429) => {
                Self::RateLimit
            }
            _ => Self::Other,
        }
    }
}

struct PendingApproval {
    ticket: uuid::Uuid,
    rpc_id: Value,
    deadline: Instant,
    proposed: Value,
}
impl PendingApproval {
    fn identity(&self, thread: &str, turn: &str) -> Result<String, &'static str> {
        let digest=peer_protocol::approval_args_digest(&json!({"protocol":"codex","thread":thread,"turn":turn,"ticket":self.ticket.to_string(),"rpc":self.rpc_id,"item":self.proposed["id"],"type":self.proposed["type"]})).map_err(|_|"runtime_invalid_permission")?;
        Ok(format!("codex-{digest}"))
    }
}
#[test]
fn codex_approval_binds_every_wire_identity() {
    let mut pending = PendingApproval {
        ticket: uuid::Uuid::new_v4(),
        rpc_id: json!(8),
        deadline: Instant::now(),
        proposed: json!({"id":"item","type":"fileChange"}),
    };
    let key = pending.identity("thread", "turn").unwrap();
    assert!(key.starts_with("codex-"));
    assert_ne!(key, pending.identity("another", "turn").unwrap());
    assert_ne!(key, pending.identity("thread", "another").unwrap());
    pending.rpc_id = json!("8");
    assert_ne!(key, pending.identity("thread", "turn").unwrap());
    pending.rpc_id = json!(8);
    pending.proposed["id"] = json!("other");
    assert_ne!(key, pending.identity("thread", "turn").unwrap());
    pending.proposed["id"] = json!("item");
    pending.ticket = uuid::Uuid::new_v4();
    assert_ne!(key, pending.identity("thread", "turn").unwrap());
}
const MAX_QUEUED_APPROVALS: usize = 8;

pub struct CodexAppServerHarness {
    interruption: Option<(
        peer_protocol::projection::CauseCode,
        &'static str,
        u64,
        bool,
    )>,
    last_observation: Instant,
    cli: ManagedCli,
    cwd: PathBuf,
    verified_read_roots: Vec<PathBuf>,
    sequence: u64,
    thread: Option<String>,
    turn: Option<String>,
    attempt: Option<RuntimeFrozenIdentity>,
    transcript: Option<Box<super::HarnessTranscript>>,
    pending: Option<PendingApproval>,
    seen: BTreeSet<String>,
    items: BTreeMap<String, Value>,
    frames: VecDeque<Value>,
    queued_approvals: VecDeque<Value>,
    poisoned: bool,
    progress: crate::progress::StallDetector,
    approved_items: BTreeMap<String, Value>,
    production: Option<Production>,
    sandbox: Sandbox,
    model: Option<String>,
    usage: Option<CodexUsage>,
    turn_images_dir: Option<tempfile::TempDir>,
    review_in_flight: bool,
    pending_progress: Vec<(
        crate::progress::StallDetector,
        crate::progress::ProgressDecision,
    )>,
}

struct Production {
    fast: bool,
    model: Option<String>,
    effort: Option<String>,
}

#[derive(Clone, Copy, Default)]
enum Sandbox {
    #[default]
    ReadOnly,
    /// Read-only workspace (ADR 154 D5) plus narrow write access strictly to the
    /// attempt-scoped 0700 control spool directory (zero workspace/tmp/network access).
    ReadOnlyControlSpool,
    WorkspaceWrite,
}

impl Sandbox {
    fn request(self) -> Option<&'static str> {
        match self {
            Self::ReadOnly => Some("read-only"),
            Self::ReadOnlyControlSpool => None,
            Self::WorkspaceWrite => Some("workspace-write"),
        }
    }

    fn matches_expected_socket_root(value: &Value) -> bool {
        let Some(expected_dir) = super::launch_resources::control_socket_dir() else {
            return false;
        };
        let Some(roots) = value["writableRoots"].as_array() else {
            return false;
        };
        if roots.len() != 1 {
            return false;
        }
        let Some(actual) = roots[0].as_str() else {
            return false;
        };
        let actual_path = std::path::Path::new(actual);
        actual_path == expected_dir
            || actual_path
                .canonicalize()
                .ok()
                .zip(expected_dir.canonicalize().ok())
                .is_some_and(|(a, b)| a == b)
    }

    fn verifies(self, value: &Value) -> bool {
        if !(value["networkAccess"].is_null() || value["networkAccess"] == false) {
            return false;
        }
        let empty_roots = value["writableRoots"].is_null() || value["writableRoots"] == json!([]);
        match self {
            Self::ReadOnly => value["type"] == "readOnly" && empty_roots,
            Self::ReadOnlyControlSpool => {
                (value["type"] == "readOnly" && empty_roots)
                    || (value["type"] == "workspaceWrite"
                        && value["excludeTmpdirEnvVar"] == true
                        && value["excludeSlashTmp"] == true
                        && Self::matches_expected_socket_root(value))
            }
            Self::WorkspaceWrite => {
                value["type"] == "workspaceWrite"
                    && (empty_roots || Self::matches_expected_socket_root(value))
            }
        }
    }
}

struct CodexUsage {
    before: UsageAmounts,
    observed: UsageAmounts,
}

fn usage_amounts(value: &Value) -> Option<UsageAmounts> {
    let cached = value["cachedInputTokens"]
        .as_u64()
        .or_else(|| value["cached_input_tokens"].as_u64())
        .or_else(|| value["cacheReadTokens"].as_u64())?;
    let written = value["cacheWriteInputTokens"].as_u64().unwrap_or(0);
    let input = value["inputTokens"]
        .as_u64()
        .or_else(|| value["input_tokens"].as_u64())?;
    let output = value["outputTokens"]
        .as_u64()
        .or_else(|| value["output_tokens"].as_u64())?;
    super::turn::amounts(
        peer_protocol::driver_ir::UsageAccountingMode::InclusiveCache,
        input,
        output,
        cached,
        written,
    )
}

fn usage_delta(total: &UsageAmounts, before: &UsageAmounts) -> Option<UsageAmounts> {
    Some(UsageAmounts {
        input_tokens: total.input_tokens.checked_sub(before.input_tokens)?,
        output_tokens: total.output_tokens.checked_sub(before.output_tokens)?,
        cache_read_tokens: total
            .cache_read_tokens
            .checked_sub(before.cache_read_tokens)?,
        cache_write_tokens: total
            .cache_write_tokens
            .checked_sub(before.cache_write_tokens)?,
        total_tokens: total.total_tokens.checked_sub(before.total_tokens)?,
    })
}

fn wire_id(v: &Value) -> Result<String, &'static str> {
    v.as_str()
        .filter(|s| !s.is_empty() && s.len() <= 256)
        .map(str::to_owned)
        .ok_or("runtime_invalid_identity")
}
impl CodexAppServerHarness {
    pub(super) async fn connect(
        launch: &ResolvedLaunch,
        cwd: &Path,
        home: &Path,
    ) -> Result<Self, &'static str> {
        let mut cli = ManagedCli::spawn(launch, &["app-server", "--stdio"], cwd, home)
            .await
            .map_err(|_| "runtime_spawn_failed")?;
        Self::initialize(&mut cli).await?;
        Ok(Self::connected(cli, cwd))
    }

    pub async fn connect_production(
        cwd: &Path,
        access: LocalAccessLevel,
        binding: &peer_protocol::runtime_harness::RuntimeBinding,
        admitted: super::AdmittedCodexLaunch,
    ) -> Result<Self, &'static str> {
        let launch = admitted.0;
        let gateway = super::launch_resources::gateway_environment();
        let mut args = vec!["app-server", "--stdio"];
        let base = gateway
            .iter()
            .find(|(key, _)| key == "OPENAI_BASE_URL")
            .map(|(_, url)| format!("model_providers.peer_gateway.base_url={url:?}"));
        if let Some(base) = base.as_deref() {
            args.extend([
                "-c",
                "model_provider=\"peer_gateway\"",
                "-c",
                "model_providers.peer_gateway.name=\"Peer gateway\"",
                "-c",
                base,
                "-c",
                "model_providers.peer_gateway.env_key=\"OPENAI_API_KEY\"",
                "-c",
                "model_providers.peer_gateway.wire_api=\"responses\"",
            ]);
        }
        let control_url = super::launch_resources::control_endpoint()
            .map(|url| format!("mcp_servers.peer_control.url={url:?}"));
        if let Some(control_url) = control_url.as_deref() {
            args.extend([
                "-c",
                control_url,
                "-c",
                "mcp_servers.peer_control.bearer_token_env_var=\"PEER_CONTROL_MCP_TOKEN\"",
                // This scoped Core endpoint applies Peer authorization and records Evidence.
                // Codex's MCP confirmation would stop the request before it reaches Core.
                "-c",
                "mcp_servers.peer_control.default_tools_approval_mode=\"approve\"",
            ]);
        }
        let cli_active = super::launch_resources::cli_active();
        let socket_dir = super::launch_resources::control_socket_dir();
        let scratch_dir = super::launch_resources::worker_scratch_dir();
        let sandbox_kind = match super::RuntimePermissionTranslator::from(access)
            .codex()
            .sandbox
        {
            "workspace-write" => Sandbox::WorkspaceWrite,
            _ if cli_active && socket_dir.is_some() => Sandbox::ReadOnlyControlSpool,
            _ => Sandbox::ReadOnly,
        };
        let socket_root_override = match (sandbox_kind, socket_dir.as_deref()) {
            (Sandbox::WorkspaceWrite, Some(dir)) => {
                let mut roots = vec![format!("{:?}", dir.to_string_lossy())];
                if let Some(scratch) = scratch_dir.as_deref() {
                    roots.push(format!("{:?}", scratch.to_string_lossy()));
                }
                Some(vec![format!(
                    "sandbox_workspace_write.writable_roots=[{}]",
                    roots.join(", ")
                )])
            }
            (Sandbox::ReadOnlyControlSpool, Some(dir)) => {
                let raw = dir.to_string_lossy();
                // Keep workspace & /tmp strictly read-only (ADR 154 D5) with zero network;
                // grant write access exclusively to the 0700 control spool directory.
                Some(vec![
                    "default_permissions=\"peer\"".into(),
                    format!(
                        "permissions.peer.filesystem={{ \"/\" = \"read\", {raw:?} = \"write\" }}"
                    ),
                ])
            }
            _ => None,
        };
        if let Some(cfgs) = socket_root_override.as_deref() {
            for cfg in cfgs {
                args.extend(["-c", cfg.as_str()]);
            }
        }
        let codex_shell_env_cfg = (cli_active
            && matches!(
                sandbox_kind,
                Sandbox::WorkspaceWrite | Sandbox::ReadOnlyControlSpool
            ))
        .then(|| {
            let sock_dir = socket_dir.as_deref()?;
            let alias = super::launch_resources::managed_cli_alias_path()?;
            let sock = sock_dir.join("c.sock");
            let unavailable = cwd.join(".peer-managed-unavailable");
            let scratch_entry = scratch_dir
                .as_deref()
                .map(|s| format!(", PEER_WORKER_SCRATCH_DIR = {:?}", s.to_string_lossy()))
                .unwrap_or_default();
            // Expose only non-secret per-attempt paths to Codex's exec shell; bearer
            // never enters argv and is read from the 0600 `.auth` file inside `sock_dir`.
            Some(format!(
                "shell_environment_policy.set={{ PEER_CONTROL_SOCKET = {:?}, PEER_CLI_BIN = {:?}, PEER_CLI_COMMAND = {:?}, PEER_AGENT_HOME = {:?}{} }}",
                sock.to_string_lossy(),
                alias.to_string_lossy(),
                alias.to_string_lossy(),
                unavailable.to_string_lossy(),
                scratch_entry,
            ))
        })
        .flatten();
        if let Some(env_cfg) = codex_shell_env_cfg.as_deref() {
            args.extend(["-c", env_cfg]);
        }
        let mut cli = ManagedCli::spawn_production(&launch, &args, cwd)
            .await
            .map_err(|_| "runtime_spawn_failed")?;
        Self::initialize(&mut cli).await?;
        let mut harness = Self::connected(cli, cwd);
        harness.production = Some(Production {
            fast: admitted.1,
            model: binding.model.clone(),
            effort: binding.effort.clone(),
        });
        harness.sandbox = sandbox_kind;
        Ok(harness)
    }

    pub(super) fn pid(&self) -> u32 {
        self.cli.pid()
    }

    pub(super) async fn stop_process(&mut self) -> Result<(), &'static str> {
        self.turn_images_dir = None;
        self.poisoned = true;
        self.cli
            .stop()
            .await
            .map_err(|_| "runtime_stop_unconfirmed")
    }

    pub(super) fn reset_for_reuse(&mut self) -> bool {
        if self.poisoned
            || self.turn.is_some()
            || self.attempt.is_some()
            || self.pending.is_some()
            || !self.frames.is_empty()
            || !self.queued_approvals.is_empty()
        {
            return false;
        }
        self.turn_images_dir = None;
        self.thread = None;
        self.model = None;
        true
    }

    async fn initialize(cli: &mut ManagedCli) -> Result<(), &'static str> {
        if let Err(err) = initialize(cli).await {
            cli.stop().await.map_err(|_| "runtime_stop_unconfirmed")?;
            return Err(err);
        }
        Ok(())
    }

    fn connected(cli: ManagedCli, cwd: &Path) -> Self {
        Self {
            cli,
            cwd: cwd.to_owned(),
            verified_read_roots: Vec::new(),
            sequence: 1,
            thread: None,
            turn: None,
            attempt: None,
            pending: None,
            transcript: None,
            seen: Default::default(),
            items: Default::default(),
            frames: Default::default(),
            queued_approvals: Default::default(),
            poisoned: false,
            interruption: None,
            last_observation: Instant::now(),
            progress: Default::default(),
            approved_items: BTreeMap::new(),
            production: None,
            sandbox: Sandbox::ReadOnly,
            model: None,
            usage: None,
            turn_images_dir: None,
            review_in_flight: false,
            pending_progress: Vec::new(),
        }
    }

    pub(super) fn set_review_in_flight(&mut self, active: bool) {
        self.review_in_flight = active;
    }

    pub(super) fn flush_pending_transcript(&mut self) -> Result<(), &'static str> {
        let progress = std::mem::take(&mut self.pending_progress);
        if progress.is_empty() {
            return Ok(());
        }
        let (Some(transcript), Some(identity)) = (self.transcript.as_ref(), self.attempt.as_ref())
        else {
            return Ok(());
        };
        for (detector, decision) in progress {
            transcript.record_progress(identity, &detector, decision)?;
        }
        Ok(())
    }
    pub fn unresolved_attempt(&self) -> Option<&RuntimeFrozenIdentity> {
        self.attempt.as_ref()
    }
    pub fn interruption(
        &self,
    ) -> Option<(
        peer_protocol::projection::CauseCode,
        &'static str,
        u64,
        bool,
    )> {
        self.interruption
    }
    pub(super) fn approval_gap(&mut self, phase: &'static str) -> &'static str {
        self.interruption = Some((
            peer_protocol::projection::CauseCode::ApprovalUnreconciled,
            phase,
            self.last_observation.elapsed().as_millis() as u64,
            false,
        ));
        "runtime_attempt_effect_unknown"
    }
    async fn frame(&mut self) -> Result<Value, &'static str> {
        // line uses cancel-safe read_until into ManagedCli.partial. Never
        // restart next(), which may already have answered a callback.
        let bytes = loop {
            match tokio::time::timeout(Duration::from_secs(15), self.cli.line(128 * 1024)).await {
                Ok(Ok(bytes)) => break bytes,
                Ok(Err(e)) if e.kind() == std::io::ErrorKind::InvalidData => {
                    return Err("runtime_frame_limit");
                }
                result => {
                    if self.attempt.is_some()
                        && tokio::time::timeout(Duration::from_millis(25), self.cli.exited()).await
                            == Ok(true)
                    {
                        return Err("runtime_process_exited");
                    }
                    if result.is_ok() {
                        return Err("runtime_disconnected");
                    }
                }
            }
        };
        serde_json::from_slice(&bytes).map_err(|_| "runtime_invalid_frame")
    }
    async fn request(&mut self, method: &str, params: Value) -> Result<Value, &'static str> {
        self.request_observed(method, params, None).await
    }

    async fn request_observed(
        &mut self,
        method: &str,
        params: Value,
        on_dispatched: Option<&mut (dyn FnMut() + Send)>,
    ) -> Result<Value, &'static str> {
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or("runtime_message_limit")?;
        let id = self.sequence;
        self.cli
            .send(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await
            .map_err(|_| "runtime_disconnected")?;
        if let Some(dispatched) = on_dispatched {
            dispatched();
        }
        for _ in 0..32 {
            let frame = self.frame().await?;
            if frame.get("method").is_some() && self.frames.len() < 32 {
                self.frames.push_back(frame);
            } else if frame["id"] == id && frame.get("method").is_none() {
                if let Some(error) = frame.get("error") {
                    let message = error["message"].as_str().unwrap_or("");
                    let lower = message.to_ascii_lowercase();
                    if error["code"] == 401
                        || error["code"] == 403
                        || lower.contains("forbidden")
                        || lower.contains("unauthorized")
                        || lower.contains("authentication")
                        || lower.contains("invalid api key")
                        || lower.contains("invalid_api_key")
                        || lower.contains("401")
                    {
                        return Err("codex_unauthorized");
                    }
                    return Err(
                        if method == "thread/resume"
                            && error["code"].as_i64() == Some(-32600)
                            && params["threadId"].as_str().is_some_and(|thread| {
                                message.strip_prefix("no rollout found for thread id ")
                                    == Some(thread)
                            })
                        {
                            "runtime_thread_missing"
                        } else if method == "turn/steer"
                            && (error["code"].as_i64() == Some(-32600)
                                || lower.contains("no active turn")
                                || lower.contains("expectedturnid")
                                || lower.contains("expected_turn_id")
                                || lower.contains("turn already")
                                || lower.contains("turn not active"))
                        {
                            "runtime_steer_turn_ended"
                        } else {
                            "runtime_request_rejected"
                        },
                    );
                }
                return frame.get("result").cloned().ok_or("runtime_invalid_frame");
            } else {
                return Err("runtime_unexpected_response");
            }
        }
        Err("runtime_message_limit")
    }

    async fn models(&mut self) -> Result<CodexModels, &'static str> {
        let mut cursor = None;
        let mut seen_cursors = BTreeSet::new();
        let mut models = BTreeSet::new();
        let mut routing_models = std::collections::BTreeMap::new();
        let mut shared_efforts: Option<Vec<String>> = None;
        // 64 pages x 128 KiB per response, also bounded by the handshake deadline.
        for _ in 0..64 {
            let reply = self
                .request(
                    "model/list",
                    json!({"cursor":cursor,"limit":50,"includeHidden":false}),
                )
                .await?;
            let page: ModelPage =
                serde_json::from_value(reply).map_err(|_| "runtime_invalid_frame")?;
            for row in page.data.into_iter().filter(|row| !row.hidden) {
                if row.model.is_empty() || row.model.len() > 256 {
                    return Err("runtime_invalid_frame");
                }
                if !super::instance::safe_catalog_id(&row.model)
                    || !models.insert(row.model.clone())
                {
                    continue;
                }
                let supported = sort_reasoning_efforts(
                    row.supported_reasoning_efforts
                        .into_iter()
                        .map(|option| option.reasoning_effort),
                );
                match &mut shared_efforts {
                    Some(shared) => shared.retain(|effort| supported.contains(effort)),
                    None => shared_efforts = Some(supported.clone()),
                }
                routing_models.insert(
                    row.model.clone(),
                    RoutingRuntimeModel {
                        supports_fast_mode: row
                            .service_tiers
                            .iter()
                            .any(|tier| tier["id"] == "fast")
                            || (row.service_tiers.is_empty()
                                && row.additional_speed_tiers.iter().any(|tier| tier == "fast")),
                        label: row.model.clone(),
                        id: row.model,
                        family: "openai".into(),
                        supports_vision: row.input_modalities.iter().any(|kind| kind == "image"),
                        reasoning_effort_levels: supported,
                        default_reasoning_effort: row.default_reasoning_effort,
                    },
                );
            }
            match page.next_cursor {
                None => {
                    return Ok(CodexModels {
                        models: models.into_iter().collect(),
                        shared_efforts: shared_efforts.unwrap_or_default(),
                        routing_models: routing_models.into_values().collect(),
                    });
                }
                Some(next)
                    if !next.trim().is_empty()
                        && next.len() <= 256
                        && seen_cursors.insert(next.clone()) =>
                {
                    cursor = Some(next)
                }
                Some(next) if next.trim().is_empty() || next.len() > 256 => {
                    return Err("runtime_catalog_invalid_cursor");
                }
                Some(_) => return Err("runtime_catalog_cursor_loop"),
            }
        }
        Err("runtime_catalog_page_limit")
    }

    async fn open(
        &mut self,
        model: Option<String>,
        resume: Option<String>,
    ) -> Result<CodexObservation, &'static str> {
        let mut start =
            json!({"cwd":self.cwd,"approvalPolicy":"on-request","approvalsReviewer":"user"});
        if let Some(sandbox) = self.sandbox.request() {
            start["sandbox"] = json!(sandbox);
        }
        if let Some(model) = model {
            start["model"] = json!(model);
        }
        let (reply, resumed, replaced_thread) = if let Some(thread) = resume {
            let mut params = start.clone();
            params["threadId"] = json!(thread);
            params["excludeTurns"] = json!(true);
            match self.request("thread/resume", params).await {
                Ok(reply) => (reply, Some(thread), None),
                Err("runtime_thread_missing" | "runtime_request_rejected") => (
                    self.request("thread/start", start).await?,
                    None,
                    Some(thread),
                ),
                Err(error) => return Err(error),
            }
        } else {
            (self.request("thread/start", start).await?, None, None)
        };
        let id = wire_id(&reply["thread"]["id"])?;
        if resumed.is_some_and(|thread| thread != id)
            || !self.sandbox.verifies(&reply["sandbox"])
            || reply["approvalPolicy"] != "on-request"
            || reply["approvalsReviewer"] != "user"
            || reply["cwd"] != json!(self.cwd)
        {
            return Err("runtime_scope_mismatch");
        }
        let model = wire_id(&reply["model"])?;
        self.model = Some(model.clone());
        self.thread = Some(id.clone());
        super::launch_resources::require_discovery().await?;
        Ok(CodexObservation::Thread {
            id,
            model,
            effort: reply["reasoningEffort"].as_str().map(str::to_owned),
            replaced_thread,
        })
    }

    pub async fn cancel_turn(&mut self) -> Result<(), &'static str> {
        if self.turn.is_some() && !self.poisoned {
            let _ = tokio::time::timeout(Duration::from_millis(190), async {
                self.operate(CodexOperation::Interrupt, None).await?;
                loop {
                    match self.next().await? {
                        CodexObservation::Completed { .. } => return Ok::<(), &'static str>(()),
                        CodexObservation::Approval { ticket, .. } => {
                            self.operate(
                                CodexOperation::Decide {
                                    ticket,
                                    approval: None,
                                    checkout: None,
                                },
                                None,
                            )
                            .await?;
                        }
                        _ => {}
                    }
                }
            })
            .await;
        }
        self.turn_images_dir = None;
        self.poisoned = true;
        self.cli
            .stop()
            .await
            .map_err(|_| "runtime_stop_unconfirmed")
    }

    pub fn set_verified_read_roots(&mut self, roots: Vec<PathBuf>) {
        self.verified_read_roots = roots
            .into_iter()
            .filter_map(|r| r.canonicalize().ok())
            .collect();
    }

    pub(super) fn direct_scope_covers(&self, item: &Value) -> bool {
        match item["type"].as_str() {
            Some("commandExecution") => {
                let cmd_ok = item["command"].as_str().is_some_and(|command| {
                    crate::input_diagnostic::shell::validate_command(command).is_ok()
                });
                if !cmd_ok {
                    return false;
                }
                if super::codex_approval::command_cwd(&self.cwd, item).is_some() {
                    return true;
                }
                let cmd_str = item["command"].as_str().unwrap_or_default();
                super::codex_approval::is_readonly_inspection_command_with_roots(
                    cmd_str,
                    &self.verified_read_roots,
                ) && item["cwd"].as_str().is_some_and(|raw| {
                    let cwd = std::path::Path::new(raw);
                    let Ok(canon) = cwd.canonicalize() else {
                        return false;
                    };
                    cwd.is_absolute()
                        && cwd.is_dir()
                        && canon.as_path() == cwd
                        && (canon.starts_with(&self.cwd)
                            || self
                                .verified_read_roots
                                .iter()
                                .any(|root| canon.starts_with(root))
                            || (self.verified_read_roots.is_empty()
                                && !super::permissions::protected_runtime_path(&canon)))
                })
            }
            Some("fileChange") => {
                matches!(self.sandbox, Sandbox::WorkspaceWrite)
                    && super::codex_approval::file_scopes(&self.cwd, item).is_some()
            }
            _ => false,
        }
    }

    pub(super) fn approval_identity(
        &self,
        ticket: uuid::Uuid,
        item: &Value,
    ) -> Result<String, &'static str> {
        let pending = self
            .pending
            .as_ref()
            .filter(|p| {
                p.ticket == ticket
                    && p.proposed == *item
                    && p.deadline > Instant::now()
                    && !p.rpc_id.is_null()
            })
            .ok_or("runtime_approval_missing")?;
        let thread = self
            .thread
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or("runtime_approval_missing")?;
        let turn = self
            .turn
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or("runtime_approval_missing")?;
        pending.identity(thread, turn)
    }

    pub(super) fn direct_approval_deadline(&self) -> Option<Instant> {
        self.pending.as_ref().map(|pending| pending.deadline)
    }

    fn enqueue_approval_wait_frame(&mut self, frame: Value) -> Option<&'static str> {
        if frame["method"] == "turn/completed" {
            self.frames.push_back(frame);
            return Some("runtime_approval_ended");
        }
        if frame.get("id").is_some() {
            if self.queued_approvals.len() < MAX_QUEUED_APPROVALS {
                self.queued_approvals.push_back(frame);
                return None;
            }
            self.frames.push_back(frame);
            return Some("runtime_approval_interleaved");
        }
        if self.frames.len() >= 32 {
            self.frames.push_back(frame);
            return Some("runtime_approval_interleaved");
        }
        self.frames.push_back(frame);
        None
    }

    pub(super) async fn wait_during_direct_approval(&mut self) -> &'static str {
        loop {
            let frame = match self.frame().await {
                Ok(frame) => frame,
                Err(error) => return error,
            };
            if let Some(code) = self.enqueue_approval_wait_frame(frame) {
                return code;
            }
        }
    }

    pub(super) async fn resolve_direct_ticket(
        &mut self,
        ticket: uuid::Uuid,
        allowed: bool,
    ) -> Result<(), &'static str> {
        let pending = self.pending.take().ok_or("runtime_approval_missing")?;
        let granted = allowed
            && pending.ticket == ticket
            && pending.deadline > Instant::now()
            && self.production.is_some()
            && self.direct_scope_covers(&pending.proposed)
            && self.approved_items.len() < 32;
        self.decision(&pending.rpc_id, granted).await?;
        if granted {
            self.approved_items
                .insert(wire_id(&pending.proposed["id"])?, pending.proposed);
        } else if allowed {
            return Err("runtime_approval_expired");
        }
        Ok(())
    }

    fn observe_usage(&mut self, usage: &Value) {
        let last = usage
            .get("last")
            .and_then(usage_amounts)
            .or_else(|| usage_amounts(usage));
        let total = usage.get("total").and_then(usage_amounts);
        match (total, last, &mut self.usage) {
            (Some(total), _, Some(current)) => current.observed = total,
            (Some(total), Some(last), None) => {
                if let Some(before) = usage_delta(&total, &last) {
                    self.usage = Some(CodexUsage {
                        before,
                        observed: total,
                    })
                }
            }
            (None, Some(last), _) => {
                self.usage = Some(CodexUsage {
                    before: UsageAmounts::default(),
                    observed: last,
                })
            }
            _ => {}
        }
    }
    fn usage_snapshot(&mut self, raw: &Value) -> Value {
        self.observe_usage(raw);
        let mut observed = raw.clone();
        if let Some(fields) = observed.as_object_mut() {
            fields.remove("turnAmounts");
            if let Some(usage) = &self.usage
                && let Some(turn) = usage_delta(&usage.observed, &usage.before)
            {
                fields.insert("turnAmounts".into(), json!(turn));
            }
        }
        observed
    }
    async fn decision(&mut self, id: &Value, allow: bool) -> Result<(), &'static str> {
        self.cli.send(&json!({"jsonrpc":"2.0","id":id,"result":{"decision":if allow{"accept"}else{"decline"}}})).await.map_err(|_|"runtime_disconnected")
    }
    async fn observe_settled_item(&mut self, id: &str, result: &Value) -> Result<(), &'static str> {
        use crate::progress::{ProgressDecision, ProgressFact, STALLED};
        let Some(started) = self.approved_items.remove(id) else {
            return Ok(());
        };
        if started["type"] != result["type"] {
            return Err("runtime_invalid_frame");
        }
        let (name, args, output) = match result["type"].as_str() {
            Some("commandExecution") => (
                "codex.commandExecution",
                json!({"command":started["command"],"cwd":started["cwd"]}),
                json!({"exitCode":result["exitCode"],"stdout":result["aggregatedOutput"]}),
            ),
            Some("fileChange") => (
                "codex.fileChange",
                json!({"changes":started["changes"]}),
                json!({"changes":result["changes"]}),
            ),
            _ => return Ok(()),
        };
        let status = if result["status"] == "completed" {
            "success"
        } else {
            "failed"
        };
        let fact =
            ProgressFact::settled(name, &args, &json!({"status":status,"output":output}), id);
        let decision = self.progress.settle_round(fact);
        if self.review_in_flight {
            self.pending_progress
                .push((self.progress.clone(), decision));
        } else {
            self.transcript
                .as_ref()
                .ok_or("runtime_receipt_required")?
                .record_progress(
                    self.attempt.as_ref().ok_or("runtime_invalid_identity")?,
                    &self.progress,
                    decision,
                )?;
        }
        match decision {
            ProgressDecision::Continue => Ok(()),
            ProgressDecision::Remind => {
                self.request(
                    "turn/steer",
                    json!({"threadId":self.thread,"expectedTurnId":self.turn,
                    "input":[{"type":"text","text":self.progress.reminder()}]}),
                )
                .await?;
                Ok(())
            }
            ProgressDecision::Stalled => Err(STALLED),
        }
    }

    async fn next(&mut self) -> Result<CodexObservation, &'static str> {
        for _ in 0..256 {
            let frame = match self
                .queued_approvals
                .pop_front()
                .or_else(|| self.frames.pop_front())
            {
                Some(f) => f,
                None => self.frame().await?,
            };
            let method = frame["method"].as_str().ok_or("runtime_invalid_frame")?;
            let p = &frame["params"];
            if method == "error" && frame.get("id").is_none() && frame.get("error").is_none() {
                if !p["error"].is_object() {
                    return Err("runtime_invalid_frame");
                }
                if p["willRetry"] == true
                    && self.turn.is_some()
                    && p["threadId"].as_str() == self.thread.as_deref()
                    && p["turnId"].as_str() == self.turn.as_deref()
                {
                    continue;
                }
                return Err("runtime_engine_error");
            }
            if method == "error" || !frame["error"].is_null() {
                return Err("runtime_invalid_frame");
            }
            if method == "account/rateLimits/updated" {
                return Ok(CodexObservation::RateLimits(p["rateLimits"].clone()));
            }
            if method == "thread/started" || method == "turn/started" {
                continue;
            }
            let matches = p["threadId"].as_str() == self.thread.as_deref()
                && self.turn.is_some()
                && p["turnId"].as_str() == self.turn.as_deref();
            if let Some(id) = frame.get("id") {
                if !matches!(
                    method,
                    "item/commandExecution/requestApproval" | "item/fileChange/requestApproval"
                ) {
                    self.cli.send(&json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Unsupported callback"}})).await.map_err(|_|"runtime_disconnected")?;
                    continue;
                }
                let item = p["itemId"].as_str().and_then(|key| self.items.remove(key));
                let observed = item.as_ref().is_some_and(|item| match method {
                    "item/commandExecution/requestApproval" => {
                        item["type"] == "commandExecution"
                            && p["command"].is_string()
                            && item["command"] == p["command"]
                            && item["cwd"] == p["cwd"]
                            && (self.production.is_some() || p["cwd"] == json!(self.cwd))
                            && (p["availableDecisions"].is_null()
                                || p["availableDecisions"].as_array().is_some_and(|decisions| {
                                    decisions.iter().any(|decision| decision == "accept")
                                }))
                    }
                    _ => {
                        item["type"] == "fileChange"
                            && item["changes"].as_array().is_some_and(|v| !v.is_empty())
                    }
                });
                let unique = self.seen.insert(id.to_string());
                if !matches
                    || !observed
                    || !unique
                    || !p["grantRoot"].is_null()
                    || !p["additionalPermissions"].is_null()
                    || !p["networkApprovalContext"].is_null()
                    // A production callback can suggest an exec-policy rule. Our reply
                    // is limited to plain accept or decline for the current command.
                    || (self.production.is_none() && !p["proposedExecpolicyAmendment"].is_null())
                    || !p["proposedNetworkPolicyAmendments"].is_null()
                {
                    self.decision(id, false).await?;
                    continue;
                }
                let ticket = uuid::Uuid::new_v4();
                self.pending = Some(PendingApproval {
                    ticket,
                    rpc_id: id.clone(),
                    deadline: Instant::now()
                        + Duration::from_secs(if self.production.is_some() { 300 } else { 10 }),
                    proposed: item.clone().ok_or("runtime_approval_missing")?,
                });
                return Ok(CodexObservation::Approval {
                    ticket,
                    method: method.into(),
                    item: item.unwrap_or_default(),
                    params: p.clone(),
                });
            }
            if method == "turn/completed"
                && p["threadId"].as_str() == self.thread.as_deref()
                && p["turn"]["id"].as_str() == self.turn.as_deref()
                && self.turn.is_some()
            {
                let status = terminal_status(p)?;
                let final_usage = p["turn"]
                    .get("tokenUsage")
                    .or_else(|| p["turn"].get("usage"))
                    .or_else(|| p.get("tokenUsage"))
                    .filter(|v| v.is_object())
                    .map(|v| self.usage_snapshot(v));
                self.review_in_flight = false;
                self.flush_pending_transcript()?;
                let transcript = self.transcript.as_ref().ok_or("runtime_receipt_required")?;
                let identity = self.attempt.as_ref().ok_or("runtime_invalid_identity")?;
                let thread = self.thread.as_deref().ok_or("runtime_invalid_identity")?;
                if let Some(usage) = self.usage.take()
                    && let Some(amounts) = usage_delta(&usage.observed, &usage.before)
                    && amounts.total_tokens > 0
                {
                    let billed = RuntimeTurnUsage {
                        provider_request_count: 1,
                        amounts,
                        request_breakdown: Vec::new(),
                    };
                    let mut actual = identity.clone();
                    actual.model.clone_from(&self.model);
                    transcript.report_usage(&actual, thread, self.turn.as_deref(), billed, None)?;
                }
                transcript.finish(identity, &status, thread)?;
                self.transcript = None;
                self.turn = None;
                self.turn_images_dir = None;
                self.items.clear();
                self.approved_items.clear();
                self.seen.clear();
                self.queued_approvals.clear();
                return Ok(CodexObservation::Completed {
                    usage: final_usage,
                    attempt: self
                        .attempt
                        .take()
                        .ok_or("runtime_invalid_identity")?
                        .attempt_id,
                    failure: (status == "failed")
                        .then(|| CodexTurnFailure::from_wire(&p["turn"]["error"])),
                    status,
                });
            }
            if !matches {
                continue;
            }
            match method {
                "item/started" | "item/completed" => {
                    let item = &p["item"];
                    let key = wire_id(&item["id"])?;
                    if method == "item/started" {
                        if self.items.len() >= 32 {
                            return Err("runtime_item_limit");
                        }
                        self.items.insert(key, item.clone());
                    } else {
                        self.items.remove(&key);
                        self.observe_settled_item(&key, item).await?;
                    }
                    return Ok(CodexObservation::Item {
                        completed: method == "item/completed",
                        item: item.clone(),
                    });
                }
                "item/agentMessage/delta" => {
                    return Ok(CodexObservation::Delta(
                        p["delta"].as_str().ok_or("runtime_invalid_frame")?.into(),
                    ));
                }
                "item/reasoning/summaryTextDelta" => {
                    return Ok(CodexObservation::ReasoningSummaryDelta {
                        item_id: wire_id(&p["itemId"])?,
                        summary_index: p["summaryIndex"].as_u64().ok_or("runtime_invalid_frame")?,
                        delta: p["delta"].as_str().ok_or("runtime_invalid_frame")?.into(),
                    });
                }
                "item/reasoning/textDelta" => {
                    return Ok(CodexObservation::ReasoningSummaryDelta {
                        item_id: wire_id(&p["itemId"])?,
                        summary_index: p["contentIndex"]
                            .as_u64()
                            .or_else(|| p["summaryIndex"].as_u64())
                            .unwrap_or(0),
                        delta: p["delta"].as_str().ok_or("runtime_invalid_frame")?.into(),
                    });
                }
                "agentReasoningDelta" => {
                    let item_id = p
                        .get("itemId")
                        .and_then(|v| wire_id(v).ok())
                        .unwrap_or_else(|| "reasoning".to_owned());
                    return Ok(CodexObservation::ReasoningSummaryDelta {
                        item_id,
                        summary_index: p["summaryIndex"]
                            .as_u64()
                            .or_else(|| p["contentIndex"].as_u64())
                            .unwrap_or(0),
                        delta: p["delta"].as_str().ok_or("runtime_invalid_frame")?.into(),
                    });
                }
                "item/commandExecution/outputDelta" | "item/fileChange/outputDelta" => {
                    return Ok(CodexObservation::WorkOutputDelta {
                        item_id: wire_id(&p["itemId"])?,
                        kind: if method == "item/commandExecution/outputDelta" {
                            CodexWorkKind::Command
                        } else {
                            CodexWorkKind::FileChange
                        },
                        delta: p["delta"].as_str().ok_or("runtime_invalid_frame")?.into(),
                    });
                }
                "thread/tokenUsage/updated" => {
                    let observed = self.usage_snapshot(&p["tokenUsage"]);
                    return Ok(CodexObservation::Usage(observed));
                }
                "model/rerouted" => {
                    self.model = Some(wire_id(&p["toModel"])?);
                }
                _ => (),
            }
        }
        Err("runtime_message_limit")
    }

    async fn operate(
        &mut self,
        op: CodexOperation<'_>,
        on_dispatched: Option<&mut (dyn FnMut() + Send)>,
    ) -> Result<CodexObservation, &'static str> {
        match op {
            CodexOperation::Open { model, resume } if self.thread.is_none() => {
                self.open(model, resume).await
            }
            CodexOperation::Start {
                identity,
                transcript,
                input,
                images,
            } if self.attempt.is_none() && self.thread.is_some() => {
                self.progress = transcript.progress(&identity)?;
                if self.progress.stalled() {
                    return Err(crate::progress::STALLED);
                }
                let input = if self.progress.reminder_pending() {
                    format!("{input}\n\n{}", self.progress.reminder())
                } else {
                    input
                };
                let mut input_items = Vec::with_capacity(images.len() + 1);
                let staged_dir = if images.is_empty() {
                    None
                } else {
                    let (dir, paths) = super::media::materialize_codex_turn_images(&images)?;
                    for path in paths {
                        input_items.push(json!({
                            "type": "localImage",
                            "path": path.to_string_lossy(),
                        }));
                    }
                    Some(dir)
                };
                if !input.trim().is_empty() || input_items.is_empty() {
                    input_items.push(json!({"type": "text", "text": input}));
                }
                let mut params = json!({"threadId": self.thread, "input": input_items});
                if self.production.as_ref().is_some_and(|p| p.fast) {
                    params["serviceTierForTurn"] = json!("fast");
                }
                let (model, effort) = match &self.production {
                    Some(selection) => (&selection.model, &selection.effort),
                    None => (&identity.model, &identity.effort),
                };
                if let Some(model) = model {
                    params["model"] = json!(model);
                }
                if let Some(effort) = effort {
                    params["effort"] = json!(effort);
                }
                // Keep the frozen identity immutable after `freeze()` so `transcript.receipt()`
                // always matches `last_frozen` even when `fast_mode` is `Some(false)` or downgraded (r45 Chain B).
                transcript.begin(
                    &identity,
                    self.thread.as_deref().ok_or("runtime_invalid_identity")?,
                )?;
                self.transcript = Some(transcript);
                self.attempt = Some(*identity);
                self.turn_images_dir = staged_dir;
                let result = self
                    .request_observed("turn/start", params, on_dispatched)
                    .await?;
                let id = wire_id(&result["turn"]["id"])?;
                self.turn = Some(id.clone());
                Ok(CodexObservation::Turn(id))
            }
            CodexOperation::Steer(input) if self.turn.is_some() && self.pending.is_none() => {
                self.request("turn/steer",json!({"threadId":self.thread,"expectedTurnId":self.turn,"input":[{"type":"text","text":input}]})).await?;
                Ok(CodexObservation::Ack)
            }
            CodexOperation::SteerWithImages { input, images }
                if self.turn.is_some() && self.pending.is_none() =>
            {
                let mut items = Vec::with_capacity(images.len() + 1);
                if !input.is_empty() {
                    items.push(json!({"type":"text","text":input}));
                }
                if !images.is_empty() {
                    let (staged_dir, paths) = super::media::materialize_codex_turn_images(&images)?;
                    for path in paths {
                        items.push(json!({"type":"localImage","path":path.to_string_lossy()}));
                    }
                    if self.turn_images_dir.is_none() {
                        self.turn_images_dir = Some(staged_dir);
                    }
                }
                if items.is_empty() {
                    return Err("runtime_invalid_input");
                }
                self.request(
                    "turn/steer",
                    json!({"threadId":self.thread,"expectedTurnId":self.turn,"input":items}),
                )
                .await?;
                Ok(CodexObservation::Ack)
            }
            CodexOperation::Interrupt if self.turn.is_some() => {
                if let Some(p) = self.pending.take() {
                    self.decision(&p.rpc_id, false).await?;
                }
                self.request(
                    "turn/interrupt",
                    json!({"threadId":self.thread,"turnId":self.turn}),
                )
                .await?;
                Ok(CodexObservation::Ack)
            }
            CodexOperation::Next if self.pending.is_none() => self.next().await,
            CodexOperation::Decide {
                ticket,
                approval,
                checkout,
            } => {
                let p = self.pending.take().ok_or("runtime_approval_missing")?;
                let valid = p.ticket == ticket && p.deadline > Instant::now();
                let within_scope = if p.proposed["type"] == "fileChange" {
                    checkout
                        .as_ref()
                        .zip(self.attempt.as_ref())
                        .is_some_and(|(scope, frozen)| scope.covers(frozen, &self.cwd, &p.proposed))
                } else {
                    // Only this inert command has a verified read-only argument
                    // and effect. Arbitrary shell text cannot inherit this grant.
                    p.proposed["command"] == "pwd" && p.proposed["cwd"] == json!(self.cwd)
                };
                let capability = if p.proposed["type"] == "fileChange" {
                    "local.file.edit"
                } else {
                    "local.shell.exec"
                };
                let permitted = approval
                    .zip(self.attempt.as_ref())
                    .is_some_and(|(grant, f)| {
                        super::approval::digest(&p.proposed).is_some_and(|d| {
                            grant.permits(
                                f,
                                p.proposed["id"].as_str().unwrap_or(""),
                                capability,
                                &d,
                            )
                        })
                    });
                let allow = valid && permitted && within_scope && self.approved_items.len() < 32;
                self.decision(&p.rpc_id, allow).await?;
                if allow {
                    self.approved_items
                        .insert(wire_id(&p.proposed["id"])?, p.proposed);
                }
                if !valid {
                    return Err("runtime_approval_expired");
                }
                Ok(CodexObservation::Ack)
            }
            _ => Err("runtime_invalid_transition"),
        }
    }
}
impl<'a> HarnessRuntime<CodexOperation<'a>> for CodexAppServerHarness {
    type Output = Result<CodexObservation, &'static str>;
    async fn drive(&mut self, op: CodexOperation<'a>) -> Self::Output {
        self.drive_with_dispatch(op, None).await
    }
}

impl CodexAppServerHarness {
    /// The callback observes a successfully written turn/start before its RPC reply.
    pub async fn drive_with_dispatch(
        &mut self,
        op: CodexOperation<'_>,
        on_dispatched: Option<&mut (dyn FnMut() + Send)>,
    ) -> Result<CodexObservation, &'static str> {
        if matches!(op, CodexOperation::Close) {
            if !self.poisoned && self.turn.is_some() {
                let _ = tokio::time::timeout(
                    Duration::from_millis(75),
                    self.operate(CodexOperation::Interrupt, None),
                )
                .await;
            }
            self.pending.take();
            self.queued_approvals.clear();
            self.turn_images_dir = None;
            self.poisoned = true;
            self.cli
                .stop()
                .await
                .map_err(|_| "runtime_stop_unconfirmed")?;
            return Ok(CodexObservation::Ack);
        }
        if self.poisoned {
            return Err("runtime_session_closed");
        }
        let (phase, seconds) = match op {
            CodexOperation::Next => ("next", 15 * 60),
            CodexOperation::Start { .. } => {
                self.interruption = None;
                self.last_observation = Instant::now();
                ("start", 30)
            }
            CodexOperation::Decide { .. } => ("approval", 30),
            _ => ("control", 30),
        };
        let result = tokio::time::timeout(
            Duration::from_secs(seconds),
            self.operate(op, on_dispatched),
        )
        .await
        .unwrap_or(Err("runtime_protocol_timeout"));
        if let Err(code) = &result {
            use peer_protocol::projection::CauseCode::*;
            let cause = match *code {
                "runtime_protocol_timeout" => ProtocolTimeout,
                "runtime_process_exited" => ProcessExited,
                "runtime_disconnected" => StreamDisconnected,
                "runtime_invalid_frame" => InvalidFrame,
                "runtime_frame_limit" => FrameLimit,
                "runtime_engine_error" => EngineError,
                "runtime_approval_missing" | "runtime_approval_expired" => ApprovalUnreconciled,
                _ => ExecutionInterrupted,
            };
            let gap = self.last_observation.elapsed().as_millis() as u64;
            self.interruption = Some((cause, phase, gap, false));
            self.pending.take();
            self.queued_approvals.clear();
            self.turn_images_dir = None;
            self.poisoned = true;
            self.cli
                .stop()
                .await
                .map_err(|_| "runtime_stop_unconfirmed")?;
            self.interruption = Some((cause, phase, gap, true));
            if self.attempt.is_some()
                && result.as_ref().err().copied() != Some(crate::progress::STALLED)
            {
                return Err("runtime_attempt_effect_unknown");
            }
        } else if !matches!(result, Ok(CodexObservation::RateLimits(_))) {
            self.last_observation = Instant::now();
        }
        result
    }
}

fn terminal_status(p: &Value) -> Result<String, &'static str> {
    let status = wire_id(&p["turn"]["status"])?;
    if (status == "completed" && (!p["turn"]["error"].is_null() || !p["error"].is_null()))
        || !matches!(status.as_str(), "completed" | "failed" | "interrupted")
    {
        return Err("runtime_invalid_frame");
    }
    Ok(status)
}
#[test]
fn conflicting_or_absent_terminal_fails_closed() {
    for params in [
        json!({"turn":{"status":"completed","error":{"message":"bad"}}}),
        json!({"turn":{"status":"completed"},"error":"bad"}),
        Value::Null,
    ] {
        assert!(terminal_status(&params).is_err());
    }
    assert_eq!(
        terminal_status(&json!({"turn":{"status":"completed"}})).unwrap(),
        "completed"
    );
}

#[test]
fn r42_concurrent_approval_requests_queue_bounded_instead_of_aborting_turn() {
    fn queue_step(
        queued: &mut VecDeque<Value>,
        frames: &mut VecDeque<Value>,
        frame: Value,
    ) -> Option<&'static str> {
        if frame["method"] == "turn/completed" {
            frames.push_back(frame);
            return Some("runtime_approval_ended");
        }
        if frame.get("id").is_some() {
            if queued.len() < MAX_QUEUED_APPROVALS {
                queued.push_back(frame);
                return None;
            }
            frames.push_back(frame);
            return Some("runtime_approval_interleaved");
        }
        if frames.len() >= 32 {
            frames.push_back(frame);
            return Some("runtime_approval_interleaved");
        }
        frames.push_back(frame);
        None
    }

    let mut queued = VecDeque::new();
    let mut frames = VecDeque::new();
    // Requests 1..=8 are queued sequentially without aborting the turn.
    for id in 1..=MAX_QUEUED_APPROVALS {
        assert_eq!(
            queue_step(
                &mut queued,
                &mut frames,
                json!({"jsonrpc":"2.0","id":id,"method":"item/commandExecution/requestApproval"}),
            ),
            None
        );
    }
    assert_eq!(queued.len(), MAX_QUEUED_APPROVALS);
    assert_eq!(queued.front().unwrap()["id"], 1);
    assert_eq!(queued.back().unwrap()["id"], MAX_QUEUED_APPROVALS);
    // 9th concurrent request overflows the bounded queue.
    assert_eq!(
        queue_step(
            &mut queued,
            &mut frames,
            json!({"jsonrpc":"2.0","id":MAX_QUEUED_APPROVALS + 1,"method":"item/commandExecution/requestApproval"}),
        ),
        Some("runtime_approval_interleaved")
    );
}

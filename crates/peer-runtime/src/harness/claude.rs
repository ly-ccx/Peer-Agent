mod approval;
mod hook;
pub use approval::ClaudeApprovalBridge;
#[cfg(test)]
pub(crate) use approval::evaluate_for_test as claude_test_evaluate;
pub use hook::run_claude_hook;

use super::{
    ClaudePermissions, ExternalImageAttachment, HarnessTranscript, MULTIMODAL_FRAME_LIMIT,
    MULTIMODAL_WRITE_TIMEOUT, RuntimePermissionDecision, RuntimePermissionTranslator,
    RuntimeToolAccess,
    cli_resolve::ResolvedLaunch,
    permissions::protected_runtime_path,
    process::{ManagedCli, PROBE_CLEANUP_BUDGET},
    runtime_file_target,
};
use crate::{
    CancellationToken,
    manifest::FrozenRuntimeInstance,
    progress::{ProgressFact, STALLED, StallDetector},
    sandbox_runtime::RuntimeSandboxFacade,
};
use peer_protocol::{
    UsageAmounts,
    runtime_harness::{
        ApprovalBridge, QuotaSource, RuntimeCapabilities, RuntimeFrozenIdentity, RuntimeKind,
    },
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::net::TcpStream;
use uuid::Uuid;

const FLAGS: &[&str] = &[
    "-p",
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    "--verbose",
    "--include-partial-messages",
    "--strict-mcp-config",
    "--setting-sources",
    "",
    "--disable-slash-commands",
];

async fn initialize(cli: &mut ManagedCli) -> Result<Value, &'static str> {
    let request = uuid::Uuid::new_v4().to_string();
    let result = tokio::time::timeout(Duration::from_secs(2), async {
        cli.send(
            &serde_json::json!({"type":"control_request","request_id":request,
            "request":{"subtype":"initialize"}}),
        )
        .await
        .ok()?;
        for _ in 0..16 {
            let reply: serde_json::Value =
                serde_json::from_slice(&cli.line(64 * 1024).await.ok()?).ok()?;
            if reply["type"] == "control_response" && reply["response"]["request_id"] == request {
                return (reply["response"]["subtype"] == "success")
                    .then(|| reply["response"]["response"].clone());
            }
        }
        None
    })
    .await;
    match result {
        Ok(Some(v)) => Ok(v),
        Ok(None) => Err(cli.failure_code("runtime_handshake_failed").await),
        Err(_) => Err(cli.failure_code("runtime_probe_timeout").await),
    }
}

pub(super) fn verify_version(version: &str) -> Result<(), &'static str> {
    // Blocking hook failures and disables for file mentions are part of the
    // protocol floor. A prerelease build is outside that verification range.
    if version.contains('-') || super::instance::version_core(version) < Some((2, 1, 299)) {
        return Err("runtime_version_unsupported");
    }
    Ok(())
}

pub(super) async fn handshake(
    launch: &ResolvedLaunch,
    home: &Path,
) -> Result<Vec<peer_protocol::model_routing::RoutingRuntimeModel>, &'static str> {
    let args = [FLAGS, &["--tools", "", "--permission-mode", "dontAsk"]].concat();
    let mut cli = ManagedCli::spawn(launch, &args, home, home)
        .await
        .map_err(|_| "runtime_spawn_failed")?;
    let result = initialize(&mut cli).await;
    cli.stop_with_budget(PROBE_CLEANUP_BUDGET)
        .await
        .map_err(|_| "runtime_stop_unconfirmed")?;
    Ok(result?["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|model| {
            let id = model["value"]
                .as_str()
                .filter(|id| super::instance::safe_catalog_id(id))?;
            let efforts = model["supportedEffortLevels"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|effort| super::instance::safe_effort_id(effort))
                .map(str::to_owned);
            Some(peer_protocol::model_routing::RoutingRuntimeModel {
                supports_fast_mode: false,
                id: id.to_owned(),
                label: id.to_owned(),
                family: "anthropic".into(),
                supports_vision: model["supportsVision"] == true,
                reasoning_effort_levels: peer_protocol::model_routing::sort_reasoning_efforts(
                    efforts,
                ),
                default_reasoning_effort: None,
            })
        })
        .collect())
}

pub(super) fn capabilities() -> RuntimeCapabilities {
    RuntimeCapabilities {
        supports_direct_chat: true,
        supports_persistent_thread: true,
        supports_mid_turn_steer: false,
        supports_approval_bridge: ApprovalBridge::Callback,
        supports_mcp_passthrough: false,
        supports_browser_native: false,
        supports_resume: true,
        supports_cancel: true,
        supports_pre_dispatch_round_limit: false,
        supports_process_tree_containment: cfg!(any(
            target_os = "macos",
            target_os = "linux",
            windows
        )),
        supports_image_input: Some(true),
        quota_source: QuotaSource::Subscription,
        models: vec![],
        efforts: vec![],
    }
}

pub struct AdmittedClaudeLaunch {
    launch: ResolvedLaunch,
    bridge: Option<ClaudeApprovalBridge>,
    summary: bool,
}

impl AdmittedClaudeLaunch {
    pub(super) fn new(launch: ResolvedLaunch) -> Self {
        Self {
            launch,
            bridge: None,
            summary: false,
        }
    }

    /// Bind this launch to the same provider that will review its proposals.
    pub fn with_approval_bridge(mut self, bridge: &ClaudeApprovalBridge) -> Self {
        self.bridge = Some(bridge.clone());
        self
    }
}

#[derive(Debug)]
pub enum ClaudeObservation {
    Text(String),
    Thinking {
        index: u64,
        text: String,
    },
    ToolProposed {
        id: String,
        name: &'static str,
    },
    ToolResult {
        id: String,
        name: &'static str,
        succeeded: bool,
        input: Option<Value>,
        output_preview: Option<String>,
        exit_code: Option<i32>,
    },
    ToolDenied {
        id: String,
        name: &'static str,
        input: Option<Value>,
        reason: &'static str,
    },
    Approval(Box<ClaudeToolRequest>),
    Completed {
        success: bool,
        result: Option<String>,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct TargetStamp {
    parent: (u64, u64),
    file: Option<((u64, u64), std::time::SystemTime, u64)>,
}

impl TargetStamp {
    fn read(path: &Path) -> Option<Self> {
        let parent = peer_store::path_dev_ino(path.parent()?).ok()?;
        let file = match path.symlink_metadata() {
            Ok(metadata) => Some((
                peer_store::path_dev_ino(path).ok()?,
                metadata.modified().ok()?,
                metadata.len(),
            )),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => return None,
        };
        Some(Self { parent, file })
    }
}

#[derive(Debug)]
pub(super) enum ClaudeToolTarget {
    File { target: PathBuf, stamp: TargetStamp },
    Shell { command: String, cwd: PathBuf },
}

#[derive(Debug)]
pub struct ClaudeToolRequest {
    stream: TcpStream,
    pub(super) id: String,
    pub(super) tool: &'static str,
    pub(super) kind: ClaudeToolTarget,
    pub(super) input: Option<Value>,
    pub(super) digest: String,
    pub(super) force_approval: bool,
}

pub struct ClaudeStreamJsonDriver {
    summary_model: Option<String>,
    cli: ManagedCli,
    hook: hook::Hook,
    _private: tempfile::TempDir,
    scope: PathBuf,
    home: PathBuf,
    protected: Vec<PathBuf>,
    attachment_root: Option<PathBuf>,
    verified_read_roots: Vec<PathBuf>,
    permissions: ClaudePermissions,
    review_bridge: Option<ClaudeApprovalBridge>,
    shell_denial: peer_sandbox::claude_shell_gate::DenialReason,
    session: String,
    attempt: Option<(RuntimeFrozenIdentity, HarnessTranscript)>,
    requests: BTreeSet<String>,
    proposals: BTreeMap<String, (String, String)>,
    approved: BTreeMap<String, (&'static str, String)>,
    progress: StallDetector,
    denied: BTreeSet<String>,
    denied_meta: BTreeMap<String, (&'static str, Option<Value>)>,
    messages: BTreeSet<String>,
    partial_blocks: BTreeSet<(String, u64)>,
    current_message: Option<String>,
    frames: VecDeque<ClaudeObservation>,
    deferred_approvals: VecDeque<Box<ClaudeToolRequest>>,
    api_failure: Option<(&'static str, tokio::time::Instant)>,
    initialized: bool,
    model: Option<String>,
    observed_usage: Option<UsageAmounts>,
    pub observed_reference: Option<f64>,
    last_error_detail: Option<String>,
    tool_inputs: BTreeMap<String, Value>,
    evidence_inputs: BTreeMap<String, Value>,
    review_in_flight: bool,
    pending_audits: Vec<(String, &'static str, bool, Option<String>)>,
    pending_progress: Vec<(StallDetector, crate::progress::ProgressDecision)>,
    closed: bool,
}

impl ClaudeStreamJsonDriver {
    pub async fn connect(
        launch: AdmittedClaudeLaunch,
        instance: &FrozenRuntimeInstance,
        workspace: &Path,
        data_home: &Path,
        permission: RuntimePermissionTranslator,
        resume: Option<Uuid>,
    ) -> Result<Self, &'static str> {
        Self::connect_scoped(
            launch, instance, workspace, data_home, permission, resume, None, None, false,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn connect_configured(
        launch: AdmittedClaudeLaunch,
        instance: &FrozenRuntimeInstance,
        workspace: &Path,
        data_home: &Path,
        permission: RuntimePermissionTranslator,
        resume: Option<Uuid>,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<Self, &'static str> {
        Self::connect_scoped(
            launch, instance, workspace, data_home, permission, resume, model, effort, false,
        )
        .await
    }

    /// Fresh, unmounted episode. A read-only launch still offers native
    /// tools, so apply the same empty-tool contract as model discovery.
    pub(super) async fn connect_summary(
        mut launch: AdmittedClaudeLaunch,
        instance: &FrozenRuntimeInstance,
        workspace: &Path,
        data_home: &Path,
        model: &str,
    ) -> Result<Self, &'static str> {
        launch.summary = true;
        Self::connect_scoped(
            launch,
            instance,
            workspace,
            data_home,
            RuntimePermissionTranslator::ReadOnly,
            None,
            Some(model),
            None,
            false,
        )
        .await
    }

    pub(super) async fn connect_worker(
        launch: AdmittedClaudeLaunch,
        instance: &FrozenRuntimeInstance,
        workspace: &Path,
        data_home: &Path,
        permission: RuntimePermissionTranslator,
        resume: Option<Uuid>,
    ) -> Result<Self, &'static str> {
        Self::connect_scoped(
            launch, instance, workspace, data_home, permission, resume, None, None, true,
        )
        .await
    }

    pub(super) fn process_id(&self) -> u32 {
        self.cli.pid()
    }
    pub fn session_id(&self) -> &str {
        &self.session
    }

    pub fn observed_model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    pub fn observed_usage(&self) -> Option<UsageAmounts> {
        self.observed_usage.clone()
    }

    pub fn last_error_detail(&self) -> Option<&str> {
        self.last_error_detail.as_deref()
    }

    pub fn set_attachment_read_root(&mut self, root: PathBuf) {
        self.attachment_root = Some(root);
    }

    pub fn set_verified_read_roots(&mut self, roots: Vec<PathBuf>) {
        self.verified_read_roots = roots
            .into_iter()
            .filter(|r| peer_policy::current_read_root(r))
            .collect();
    }

    fn shell_context(&self, managed: bool) -> crate::approval_kernel::ApprovalContext {
        use crate::approval_kernel::{ApprovalContext, access_tier};
        let mut ctx = ApprovalContext::new(
            access_tier(self.permissions.translator().peer_native()),
            self.permissions.is_read_only(),
            self.scope.clone(),
        );
        ctx.data_home = Some(self.home.clone());
        ctx.write_roots.push(self.scope.clone());
        ctx.managed_bot_sandbox =
            managed || self.scope.parent() == Some(self.home.join("projects/managed").as_path());
        ctx.is_worktree_isolated = self
            .scope
            .starts_with(self.home.join("goal-plans/worktrees"));
        ctx.verified_read_roots = self.verified_read_roots.clone();
        ctx.attachment_root = self.attachment_root.clone();
        ctx
    }

    fn admits_shell_review(&self, command: &str) -> bool {
        self.permissions.host_review
            && self.permissions.admits_bash_for_approval_with_roots(
                command,
                self.attachment_root.as_deref(),
                &self.verified_read_roots,
            )
    }

    fn is_allowed_verified_read(&self, target: &Path) -> bool {
        let Ok(canon) = target.canonicalize() else {
            return false;
        };
        peer_policy::verified_read_relative(&self.verified_read_roots, &canon).is_some_and(|rel| {
            !crate::manifest::contains_high_confidence_secret(&rel.to_string_lossy())
        })
    }

    fn is_allowed_attachment_read(&self, target: &Path, allow_dir: bool) -> bool {
        self.attachment_root.as_deref().is_some_and(|root| {
            crate::providers::mounted_attachment_read(root, target, allow_dir).is_some()
        })
    }

    pub fn take_tool_input(&mut self, id: &str) -> Option<Value> {
        self.tool_inputs.remove(id)
    }

    #[allow(clippy::too_many_arguments)]
    async fn connect_scoped(
        launch: AdmittedClaudeLaunch,
        instance: &FrozenRuntimeInstance,
        workspace: &Path,
        data_home: &Path,
        permission: RuntimePermissionTranslator,
        resume: Option<Uuid>,
        requested_model: Option<&str>,
        requested_effort: Option<&str>,
        worker: bool,
    ) -> Result<Self, &'static str> {
        let mut admitted = launch;
        let launch = &mut admitted.launch;
        let config = if let Some(dir) = super::launch_resources::gateway_config_dir() {
            dir
        } else if let Some((_, path)) = &launch.config_override {
            path.canonicalize()
                .map_err(|_| "runtime_config_dir_unavailable")?
        } else {
            let root = data_home
                .join("runtime-accounts")
                .join(&instance.instance.settings.instance_id);
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder
                .create(&root)
                .map_err(|_| "runtime_config_dir_unavailable")?;
            let config = root
                .canonicalize()
                .map_err(|_| "runtime_config_dir_unavailable")?;
            let home = data_home
                .canonicalize()
                .map_err(|_| "runtime_config_dir_unavailable")?;
            if config
                != home
                    .join("runtime-accounts")
                    .join(&instance.instance.settings.instance_id)
            {
                return Err("runtime_config_dir_unavailable");
            }
            config
        };
        // Only configured BYOS instances receive a native config override.
        // Keep the private HOME and protected paths for all tool execution.
        launch.config_override = Some(("CLAUDE_CONFIG_DIR".into(), config.clone()));
        Self::spawn(
            admitted,
            workspace,
            data_home,
            config,
            permission,
            resume,
            requested_model,
            requested_effort,
            worker,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn spawn(
        admitted: AdmittedClaudeLaunch,
        workspace: &Path,
        data_home: &Path,
        config: PathBuf,
        permission: RuntimePermissionTranslator,
        resume: Option<Uuid>,
        requested_model: Option<&str>,
        requested_effort: Option<&str>,
        worker: bool,
    ) -> Result<Self, &'static str> {
        let scope = workspace
            .canonicalize()
            .map_err(|_| "runtime_scope_unverified")?;
        let home = data_home
            .canonicalize()
            .map_err(|_| "runtime_scope_unverified")?;
        let hook = hook::Hook::bind()
            .await
            .map_err(|_| "runtime_private_hook_unavailable")?;
        let private = tempfile::Builder::new()
            .prefix("peer-claude-")
            .tempdir()
            .map_err(|_| "runtime_private_hook_unavailable")?;
        let settings = private.path().join("hooks.json");
        let executable = std::env::current_exe().map_err(|_| "runtime_private_hook_unavailable")?;
        hook::Hook::settings(&executable, &settings)
            .map_err(|_| "runtime_private_hook_unavailable")?;
        let settings = settings
            .to_str()
            .ok_or("runtime_private_hook_unavailable")?;
        let session = resume.unwrap_or_else(Uuid::new_v4).to_string();
        let probe = peer_sandbox::sandbox::OsExecutionSandbox::probe().await;
        // CLI startup has no claimed Shell action. A directory spelling
        // alone cannot attest the Worktree condition.
        let AdmittedClaudeLaunch {
            launch,
            bridge,
            summary,
        } = admitted;
        if summary
            && (bridge.is_some()
                || resume.is_some()
                || worker
                || permission != RuntimePermissionTranslator::ReadOnly
                || super::launch_resources::cli_active()
                || super::launch_resources::control_endpoint().is_some()
                || requested_model.is_none_or(|m| m.trim().is_empty() || m.trim() != m))
        {
            return Err("runtime_authority_changed");
        }
        let permissions = permission.claude_for(bridge.as_ref());
        let shell_facts =
            RuntimeSandboxFacade::claude_shell_facts(permission, &probe.availability, false);
        let shell_denial = permission.claude_shell_denial(&shell_facts);
        let mounted_control = super::launch_resources::control_endpoint();
        let mut args = [
            FLAGS,
            &[
                "--tools",
                if summary { "" } else { permissions.tools },
                "--allowedTools",
                permissions.allowed_tools,
                "--disallowedTools",
                permissions.disallowed_tools,
                "--permission-mode",
                permissions.permission_mode,
                "--settings",
                settings,
                if resume.is_some() {
                    "--resume"
                } else {
                    "--session-id"
                },
                &session,
            ],
        ]
        .concat();
        let control = mounted_control.map(|url| json!({"mcpServers":{
            "peer_control":{"type":"http","url":url,"headers":{"Authorization":"Bearer ${PEER_CONTROL_MCP_TOKEN}"}}
        }}).to_string());
        if let Some(config) = control.as_deref() {
            args.extend(["--mcp-config", config]);
        }
        let model = super::launch_resources::gateway_model().or_else(|| {
            requested_model
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .map(str::to_owned)
        });
        if summary && model.as_deref() != requested_model {
            return Err("runtime_authority_changed");
        }
        if let Some(model) = model.as_deref() {
            args.extend(["--model", model]);
        }
        let effort = requested_effort
            .map(str::trim)
            .filter(|level| !level.is_empty() && *level != "default");
        if let Some(effort) = effort {
            args.extend(["--effort", effort]);
        }
        let mut protected = vec![
            config,
            private
                .path()
                .canonicalize()
                .map_err(|_| "runtime_scope_unverified")?,
        ];
        // The supervisor independently verifies isolated worktrees and authorized
        // in-place roots before using them as the Worker cwd. Any path inside
        // Peer home other than a managed worktree or the Global Bot sandbox is
        // rejected; external folders also protect Peer home from tool access.
        if !worker {
            protected.push(home.clone());
        } else if scope.starts_with(&home) {
            let worktrees = home.join("goal-plans/worktrees");
            let global_sandbox = home.join("global-workspace");
            if !scope.starts_with(&worktrees) && scope != global_sandbox {
                return Err("runtime_checkout_unverified");
            }
        } else {
            protected.push(home.clone());
        }
        let instances = crate::manifest::RuntimeInstanceStore::new(&home)
            .list()
            .map_err(|_| "runtime_scope_unverified")?;
        protected.extend(
            instances
                .instances
                .iter()
                .filter_map(|entry| entry.settings.config_dir.as_deref())
                .filter_map(|path| Path::new(path).canonicalize().ok()),
        );
        let cli = ManagedCli::spawn_with_environment(
            &launch,
            &args,
            &scope,
            Some(private.path()),
            &[
                (hook::TOKEN_ENV, &hook.token),
                (hook::PORT_ENV, &hook.port),
                ("CLAUDE_CODE_DISABLE_FILE_MENTIONS", "1"),
                ("DISABLE_AUTOUPDATER", "1"),
                ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
            ],
        )
        .await
        .map_err(|_| "runtime_spawn_failed")?;
        let mut driver = Self {
            summary_model: requested_model.filter(|_| summary).map(str::to_owned),
            cli,
            hook,
            _private: private,
            scope,
            home,
            protected,
            attachment_root: None,
            verified_read_roots: Vec::new(),
            permissions,
            review_bridge: bridge,
            shell_denial,
            session,
            attempt: None,
            requests: BTreeSet::new(),
            proposals: BTreeMap::new(),
            approved: BTreeMap::new(),
            progress: StallDetector::default(),
            denied: BTreeSet::new(),
            denied_meta: BTreeMap::new(),
            messages: BTreeSet::new(),
            partial_blocks: BTreeSet::new(),
            current_message: None,
            frames: VecDeque::new(),
            deferred_approvals: VecDeque::new(),
            api_failure: None,
            initialized: false,
            model: None,
            observed_usage: None,
            observed_reference: None,
            last_error_detail: None,
            tool_inputs: BTreeMap::new(),
            evidence_inputs: BTreeMap::new(),
            review_in_flight: false,
            pending_audits: Vec::new(),
            pending_progress: Vec::new(),
            closed: false,
        };
        if let Err(error) = initialize(&mut driver.cli).await {
            driver.stop().await?;
            return Err(error);
        }
        if let Err(error) = super::launch_resources::require_discovery().await {
            driver.stop().await?;
            return Err(error);
        }
        Ok(driver)
    }

    pub fn shell_denial_reason(&self) -> &'static str {
        self.shell_denial.code()
    }

    pub async fn start(
        &mut self,
        identity: RuntimeFrozenIdentity,
        transcript: HarnessTranscript,
        prompt: &str,
        images: &[ExternalImageAttachment],
    ) -> Result<(), &'static str> {
        if self.attempt.is_some()
            || self.closed
            || identity.run_runtime_kind != RuntimeKind::ClaudeCode
            || self.summary_model.is_some() != transcript.is_handoff_summary()
            || (self.summary_model.is_some()
                && (identity.model != self.summary_model || !images.is_empty()))
        {
            return Err("runtime_attempt_effect_unknown");
        }
        self.progress = transcript.progress(&identity)?;
        if self.progress.stalled() {
            return Err(STALLED);
        }
        transcript.begin(&identity, &self.session)?;
        self.attempt = Some((identity, transcript));
        let content = if images.is_empty() {
            json!(prompt)
        } else {
            let mut blocks = Vec::with_capacity(images.len() + 1);
            for image in images {
                blocks.push(json!({
                    "type": "image",
                    "source": {
                        "type": "base64",
                        "media_type": image.mime_type,
                        "data": image.base64(),
                    },
                }));
            }
            if !prompt.trim().is_empty() {
                blocks.push(json!({"type": "text", "text": prompt}));
            }
            Value::Array(blocks)
        };
        let payload = json!({
            "type": "user",
            "session_id": self.session,
            "parent_tool_use_id": null,
            "message": { "role": "user", "content": content },
        });
        if images.is_empty() {
            tokio::time::timeout(Duration::from_secs(2), self.cli.send(&payload))
                .await
                .map_err(|_| "runtime_disconnected")?
                .map_err(|_| "runtime_disconnected")
        } else {
            self.cli
                .send_with_limit(&payload, MULTIMODAL_FRAME_LIMIT, MULTIMODAL_WRITE_TIMEOUT)
                .await
                .map_err(|err| {
                    if err.to_string().contains("oversize") {
                        "CONVERSATION_ATTACHMENT_TOO_LARGE"
                    } else {
                        "runtime_disconnected"
                    }
                })
        }
    }

    pub async fn next(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<ClaudeObservation, &'static str> {
        if self.attempt.is_none() || self.closed {
            return Err("runtime_attempt_unavailable");
        }
        loop {
            if cancel.is_cancelled() {
                return Err("CANCELLED");
            }
            if let Some(frame) = self.frames.pop_front() {
                return Ok(frame);
            }
            if let Some((reason, deadline)) = self.api_failure {
                let frame = tokio::select! {
                    _ = cancel.cancelled() => return Err("CANCELLED"),
                    frame = tokio::time::timeout_at(deadline,self.cli.observed_line(1024*1024)) => frame,
                };
                let Ok(Ok(bytes)) = frame else {
                    return Err(if reason == "authentication failed" {
                        "claude_auth_result_unconfirmed"
                    } else {
                        "claude_api_result_unconfirmed"
                    });
                };
                self.observe(&serde_json::from_slice(&bytes).map_err(|_| "runtime_invalid_frame")?)
                    .await?;
                continue;
            }
            if self.approved.is_empty()
                && let Some(request) = self.deferred_approvals.pop_front()
            {
                return Ok(ClaudeObservation::Approval(request));
            }
            if self.progress.stalled() {
                return Err(STALLED);
            }
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err("CANCELLED"),
                frame = self.cli.observed_line(1024 * 1024) => {
                    let frame=match frame {Ok(bytes)=>bytes,Err(code)=>return Err(self.cli.failure_code(code).await)};
                    let Ok(value) = serde_json::from_slice(&frame) else {
                        return Err(self.cli.failure_code("runtime_invalid_frame").await);
                    };
                    self.observe(&value).await?;
                }
                accepted = self.hook.listener.accept() => {
                    let (stream, _) = accepted.map_err(|_| "runtime_private_hook_unavailable")?;
                    let request = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return Err("CANCELLED"),
                        packet = self.hook.authenticate(stream) => packet,
                    };
                    if let Some((stream, request)) = request
                        && let Some(request) = self.admit_request(stream, request, cancel).await?
                    {
                        self.frames.push_back(ClaudeObservation::Approval(Box::new(request)));
                    }
                }
            }
        }
    }

    async fn admit_request(
        &mut self,
        stream: TcpStream,
        request: hook::Request,
        cancel: &CancellationToken,
    ) -> Result<Option<ClaudeToolRequest>, &'static str> {
        if self.summary_model.is_some() {
            let _ = hook::reply(stream, false).await;
            return Err("task_turn_tools_denied");
        }
        let valid = request.session_id == self.session
            && Path::new(&request.cwd)
                .canonicalize()
                .is_ok_and(|cwd| cwd == self.scope)
            && request.hook_event_name == "PreToolUse"
            && wire_id(&Value::String(request.tool_use_id.clone())).is_some();
        let fresh = valid && self.requests.insert(request.tool_use_id.clone());
        if matches!(request.tool_name.as_str(), "Bash" | "PowerShell") {
            let tool: &'static str = if request.tool_name == "Bash" {
                "Bash"
            } else {
                "PowerShell"
            };
            let mut denial_reason = self.shell_denial_reason();
            if fresh {
                let param_hash = if let Some(hash) = approval::shell_param_hash(&request) {
                    self.wire_proposal_matches(&request.tool_use_id, tool, &hash, cancel)
                        .await?
                        .then_some(hash)
                } else {
                    None
                };
                let sanitized_input = self
                    .evidence_inputs
                    .get(&request.tool_use_id)
                    .cloned()
                    .unwrap_or_else(|| sanitize_claude_tool_input(&request.tool_input));
                let summary = summarize_claude_input(tool, Some(&sanitized_input));
                let command = request.tool_input["command"].as_str();
                let eligible = command.is_some_and(|cmd| self.admits_shell_review(cmd));
                if tool == "Bash"
                    && eligible
                    && !cancel.is_cancelled()
                    && let Some(cmd) = command
                    && let Some(digest) = param_hash.as_deref()
                {
                    // Fast-pass strictly validated pure managed `peer` CLI invocations;
                    // the Core control server enforces token, role, policy, and Evidence.
                    if super::managed_cli::is_pure_managed_peer_cli_command(cmd) {
                        self.approved
                            .insert(request.tool_use_id.clone(), (tool, digest.to_owned()));
                        self.audit(&request.tool_use_id, tool, true, summary.as_deref())?;
                        hook::reply(stream, true)
                            .await
                            .map_err(|_| "runtime_private_hook_unavailable")?;
                        return Ok(None);
                    }
                    return Ok(Some(ClaudeToolRequest {
                        stream,
                        id: request.tool_use_id,
                        tool,
                        kind: ClaudeToolTarget::Shell {
                            command: cmd.to_owned(),
                            cwd: self.scope.clone(),
                        },
                        input: Some(sanitized_input),
                        digest: digest.to_owned(),
                        force_approval: true,
                    }));
                }
                if self.permissions.is_read_only() {
                    denial_reason = "runtime_shell_permission_tier_denied";
                } else if tool == "Bash"
                    && self.permissions.host_review
                    && command.is_some()
                    && !eligible
                {
                    denial_reason = "protected_command_denied";
                }
                self.denied.insert(request.tool_use_id.clone());
                self.denied_meta.insert(
                    request.tool_use_id.clone(),
                    (tool, Some(sanitized_input.clone())),
                );
                let (identity, transcript) =
                    self.attempt.as_ref().ok_or("runtime_attempt_unavailable")?;
                transcript.claude_hook_decision(
                    identity,
                    &request.tool_use_id,
                    tool,
                    false,
                    Some((denial_reason, param_hash.as_deref())),
                    summary.as_deref(),
                )?;
                self.frames.push_back(ClaudeObservation::ToolDenied {
                    id: request.tool_use_id,
                    name: tool,
                    input: Some(sanitized_input),
                    reason: denial_reason,
                });
            }
            // PowerShell, ReadOnly, and protected-path/secret Bash remain closed.
            hook::reply_denied(stream, denial_reason)
                .await
                .map_err(|_| "runtime_private_hook_unavailable")?;
            return Ok(None);
        }
        if fresh
            && !cancel.is_cancelled()
            && super::launch_resources::control_endpoint().is_some()
            && super::launch_resources::allows_control_tool(&request.tool_name)
        {
            // This releases only the native forwarding hook. The private
            // server still checks its scope and the Core tool admission.
            hook::reply(stream, true)
                .await
                .map_err(|_| "runtime_private_hook_unavailable")?;
            return Ok(None);
        }
        if fresh
            && !cancel.is_cancelled()
            && let Some((tool, target)) = self.discovery_target(&request)
            && self.permissions.decide(
                RuntimeToolAccess::Read,
                target.starts_with(&self.scope)
                    || self.is_allowed_attachment_read(&target, true)
                    || self.is_allowed_verified_read(&target),
                false,
            ) == RuntimePermissionDecision::CheckGrant
            && let Some(digest) = super::approval::digest(&request.tool_input)
            && self
                .wire_proposal_matches(&request.tool_use_id, tool, &digest, cancel)
                .await?
        {
            let sanitized_input = self
                .evidence_inputs
                .get(&request.tool_use_id)
                .cloned()
                .unwrap_or_else(|| sanitize_claude_tool_input(&request.tool_input));
            let summary = summarize_claude_input(tool, Some(&sanitized_input));
            self.approved
                .insert(request.tool_use_id.clone(), (tool, digest));
            self.audit(&request.tool_use_id, tool, true, summary.as_deref())?;
            hook::reply(stream, true)
                .await
                .map_err(|_| "runtime_private_hook_unavailable")?;
            return Ok(None);
        }
        if fresh && let Some((tool, target, access)) = self.tool_target(&request) {
            let in_scope = target.starts_with(&self.scope)
                || (access == RuntimeToolAccess::Read
                    && (self.is_allowed_attachment_read(&target, false)
                        || self.is_allowed_verified_read(&target)));
            let decision = self.permissions.decide(access, in_scope, false);
            if decision != RuntimePermissionDecision::Deny
                && let Some(digest) = super::approval::digest(&request.tool_input)
                && let Some(stamp) = TargetStamp::read(&target)
                && self
                    .wire_proposal_matches(&request.tool_use_id, tool, &digest, cancel)
                    .await?
            {
                let sanitized_input = self
                    .evidence_inputs
                    .get(&request.tool_use_id)
                    .cloned()
                    .unwrap_or_else(|| sanitize_claude_tool_input(&request.tool_input));
                return Ok(Some(ClaudeToolRequest {
                    stream,
                    id: request.tool_use_id,
                    tool,
                    kind: ClaudeToolTarget::File { target, stamp },
                    input: Some(sanitized_input),
                    digest,
                    force_approval: decision == RuntimePermissionDecision::Ask,
                }));
            }
        }
        if fresh {
            let denied_tool = known_claude_tool_name(&request.tool_name);
            let sanitized_input = self
                .evidence_inputs
                .get(&request.tool_use_id)
                .cloned()
                .unwrap_or_else(|| sanitize_claude_tool_input(&request.tool_input));
            let summary = summarize_claude_input(denied_tool, Some(&sanitized_input));
            self.denied.insert(request.tool_use_id.clone());
            self.denied_meta.insert(
                request.tool_use_id.clone(),
                (denied_tool, Some(sanitized_input.clone())),
            );
            self.audit(&request.tool_use_id, denied_tool, false, summary.as_deref())?;
            self.frames.push_back(ClaudeObservation::ToolDenied {
                id: request.tool_use_id,
                name: denied_tool,
                input: Some(sanitized_input),
                reason: "runtime_policy_denied",
            });
        }
        let _ = hook::reply(stream, false).await;
        Ok(None)
    }

    async fn wire_proposal_matches(
        &mut self,
        id: &str,
        tool: &str,
        digest: &str,
        cancel: &CancellationToken,
    ) -> Result<bool, &'static str> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            if let Some((name, observed)) = self.proposals.remove(id) {
                return Ok(name == tool && observed == digest);
            }
            let frame = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Ok(false),
                _ = tokio::time::sleep_until(deadline) => return Ok(false),
                frame = self.cli.observed_line(1024 * 1024) => frame?,
            };
            let event: Value =
                serde_json::from_slice(&frame).map_err(|_| "runtime_invalid_frame")?;
            if event["type"] == "result" {
                return Err("runtime_attempt_effect_unknown");
            }
            self.observe(&event).await?;
        }
    }

    fn discovery_target(&self, request: &hook::Request) -> Option<(&'static str, PathBuf)> {
        let tool: &'static str = match request.tool_name.as_str() {
            "Glob" => "Glob",
            "Grep" => "Grep",
            "LS" => "LS",
            _ => return None,
        };
        let args = request.tool_input.as_object()?;
        for key in ["path", "glob", "pattern"] {
            if let Some(value) = args.get(key) {
                match value {
                    Value::Null => {}
                    Value::String(text) => {
                        if text.contains(['\r', '\n', '\0']) {
                            return None;
                        }
                    }
                    _ => return None,
                }
            }
        }
        if matches!(tool, "Glob" | "Grep") {
            for key in ["glob", "pattern"] {
                if let Some(text) = args.get(key).and_then(Value::as_str)
                    && !safe_discovery_pattern(text, key == "glob" || tool == "Glob")
                {
                    return None;
                }
            }
        }
        let target = match args.get("path").and_then(Value::as_str).map(str::trim) {
            None | Some("") => self.scope.clone(),
            Some(raw) => {
                if raw.starts_with('~') {
                    return None;
                }
                let raw_path = Path::new(raw);
                if raw_path.is_absolute()
                    && let Some(att_root) = self.attachment_root.as_deref()
                    && let Some(mounted) =
                        crate::providers::mounted_attachment_read(att_root, raw_path, true)
                {
                    return Some((tool, mounted));
                }
                let has_parent_dir = raw_path
                    .components()
                    .any(|component| matches!(component, std::path::Component::ParentDir));
                let candidate = if raw_path.is_absolute() {
                    raw_path.to_path_buf()
                } else {
                    self.scope.join(raw_path)
                };
                if let Ok(rel) = candidate.strip_prefix(&self.scope) {
                    if !has_parent_dir && protected_runtime_path(rel) {
                        return None;
                    }
                } else if !has_parent_dir && protected_runtime_path(raw_path) {
                    return None;
                }
                if has_parent_dir && protected_runtime_path(raw_path) {
                    return None;
                }
                if candidate.exists() {
                    candidate.canonicalize().ok()?
                } else if has_parent_dir {
                    return None;
                } else {
                    runtime_file_target(&self.scope, &candidate)?
                }
            }
        };
        if !self.safe_read_target(&target) {
            return None;
        }
        Some((tool, target))
    }

    fn tool_target(
        &self,
        request: &hook::Request,
    ) -> Option<(&'static str, PathBuf, RuntimeToolAccess)> {
        let input = &request.tool_input;
        let raw_str = input["file_path"].as_str()?.trim();
        if raw_str.is_empty() || raw_str.starts_with('~') || raw_str.contains(['\r', '\n', '\0']) {
            return None;
        }
        let raw = Path::new(raw_str);
        let args = input.as_object()?;
        let only = |allowed: &[&str]| args.keys().all(|key| allowed.contains(&key.as_str()));
        if request.tool_name == "Read" {
            if !only(&["file_path", "offset", "limit", "pages"]) {
                return None;
            }
            if raw.is_absolute()
                && let Some(att_root) = self.attachment_root.as_deref()
                && let Some(mounted) =
                    crate::providers::mounted_attachment_read(att_root, raw, false)
                && mounted.is_file()
            {
                return Some(("Read", mounted, RuntimeToolAccess::Read));
            }
            let candidate = if raw.is_absolute() {
                raw.to_path_buf()
            } else {
                self.scope.join(raw)
            };
            let raw_check = raw.strip_prefix(&self.scope).unwrap_or(raw);
            if protected_runtime_path(raw_check) {
                return None;
            }
            let target = candidate.canonicalize().ok()?;
            if !target.is_file() || !self.safe_read_target(&target) {
                return None;
            }
            return Some(("Read", target, RuntimeToolAccess::Read));
        }
        if !raw.is_absolute() {
            return None;
        }
        let target = runtime_file_target(&self.scope, raw)?;
        if !self.safe_write_target(&target) {
            return None;
        }
        let tool = match request.tool_name.as_str() {
            "Edit"
                if only(&["file_path", "old_string", "new_string", "replace_all"])
                    && input["old_string"].is_string()
                    && input["new_string"].is_string()
                    && target.is_file() =>
            {
                ("Edit", RuntimeToolAccess::Write)
            }
            "Write" if only(&["file_path", "content"]) && input["content"].is_string() => {
                ("Write", RuntimeToolAccess::Write)
            }
            _ => return None,
        };
        Some((tool.0, target, tool.1))
    }

    fn safe_write_target(&self, target: &Path) -> bool {
        target.starts_with(&self.scope)
            && target
                .strip_prefix(&self.scope)
                .is_ok_and(|path| !protected_runtime_path(path))
            && !self.protected.iter().any(|root| target.starts_with(root))
            && !self
                .attachment_root
                .as_deref()
                .is_some_and(|root| target.starts_with(root))
    }

    fn safe_read_target(&self, target: &Path) -> bool {
        if self.protected.iter().any(|root| target.starts_with(root)) {
            return false;
        }
        if self.is_allowed_attachment_read(target, true) || self.is_allowed_verified_read(target) {
            return true;
        }
        if let Ok(rel) = target.strip_prefix(&self.scope) {
            return !protected_runtime_path(rel);
        }
        // Managed Bot sandboxes never read outside their own directory.
        if self.scope.parent() == Some(self.home.join("projects/managed").as_path()) {
            return false;
        }
        // Host data home (including project-runtime, credentials, other worktrees)
        // stays strictly closed outside `self.scope`.
        if target.starts_with(&self.home) {
            return false;
        }
        !protected_runtime_path(target)
            && !crate::manifest::contains_high_confidence_secret(&target.to_string_lossy())
    }

    pub(super) async fn defer_approval(
        &mut self,
        request: Box<ClaudeToolRequest>,
    ) -> Result<(), &'static str> {
        if self.deferred_approvals.len() >= 16 {
            self.decide(*request, false).await?;
            return Ok(());
        }
        self.deferred_approvals.push_back(request);
        Ok(())
    }

    pub(super) async fn decide(
        &mut self,
        request: ClaudeToolRequest,
        allowed: bool,
    ) -> Result<bool, &'static str> {
        let allowed = match &request.kind {
            ClaudeToolTarget::File { target, stamp } => {
                let safe = if request.tool == "Read" {
                    target.is_file()
                        && target.canonicalize().ok().as_ref() == Some(target)
                        && self.safe_read_target(target)
                } else {
                    runtime_file_target(&self.scope, target).as_ref() == Some(target)
                        && self.safe_write_target(target)
                };
                allowed && safe && TargetStamp::read(target).as_ref() == Some(stamp)
            }
            ClaudeToolTarget::Shell { command, cwd } => {
                allowed
                    && cwd == &self.scope
                    && self.scope.is_dir()
                    && self.admits_shell_review(command)
            }
        };
        let summary = summarize_claude_input(request.tool, request.input.as_ref());
        if allowed {
            self.approved
                .insert(request.id.clone(), (request.tool, request.digest));
        } else {
            self.denied.insert(request.id.clone());
            self.denied_meta
                .insert(request.id.clone(), (request.tool, request.input));
        }
        let audit = self.audit(&request.id, request.tool, allowed, summary.as_deref());
        let sent = hook::reply(request.stream, allowed && audit.is_ok()).await;
        audit?;
        if allowed {
            sent.map_err(|_| "runtime_attempt_effect_unknown")?;
        }
        Ok(allowed)
    }

    pub(super) fn set_review_in_flight(&mut self, active: bool) {
        self.review_in_flight = active;
    }

    pub(super) fn flush_pending_transcript(&mut self) -> Result<(), &'static str> {
        let audits = std::mem::take(&mut self.pending_audits);
        let progress = std::mem::take(&mut self.pending_progress);
        if audits.is_empty() && progress.is_empty() {
            return Ok(());
        }
        let Some((identity, transcript)) = self.attempt.as_ref() else {
            return Ok(());
        };
        for (id, tool, allowed, summary) in audits {
            transcript.claude_hook_decision(
                identity,
                &id,
                tool,
                allowed,
                None,
                summary.as_deref(),
            )?;
        }
        for (detector, decision) in progress {
            transcript.record_progress(identity, &detector, decision)?;
        }
        Ok(())
    }

    fn audit(
        &mut self,
        id: &str,
        tool: &'static str,
        allowed: bool,
        summary: Option<&str>,
    ) -> Result<(), &'static str> {
        if self.review_in_flight {
            self.pending_audits
                .push((id.to_owned(), tool, allowed, summary.map(str::to_owned)));
            return Ok(());
        }
        let (identity, transcript) = self.attempt.as_ref().ok_or("runtime_attempt_unavailable")?;
        transcript.claude_hook_decision(identity, id, tool, allowed, None, summary)
    }

    async fn wait_during_review(&mut self) -> &'static str {
        loop {
            let frame = match self.cli.observed_line(1024 * 1024).await {
                Ok(frame) => frame,
                Err(code) => return code,
            };
            let Ok(event) = serde_json::from_slice::<Value>(&frame) else {
                return "runtime_invalid_frame";
            };
            if event["type"] == "result" {
                return "runtime_attempt_effect_unknown";
            }
            if let Err(error) = self.observe(&event).await {
                return error;
            }
            if self.frames.len() > 128 {
                return "runtime_message_limit";
            }
        }
    }

    async fn observe(&mut self, event: &Value) -> Result<(), &'static str> {
        if event["type"] == "error" {
            return Err("runtime_invalid_frame");
        }
        if event["type"] == "control_request" {
            let id = wire_id(&event["request_id"]).ok_or("runtime_invalid_frame")?;
            tokio::time::timeout(Duration::from_secs(2), self.cli.send(&json!({
                "type":"control_response","response":{"subtype":"error","request_id":id,"error":"Peer has not authorized this request"},
            }))).await.map_err(|_| "runtime_disconnected")?.map_err(|_| "runtime_disconnected")?;
            return Ok(());
        }
        if event["type"] == "control_response" {
            return Ok(());
        }
        let pre_init_error_result = !self.initialized
            && event["type"] == "result"
            && event["is_error"] == true
            && event["session_id"].is_null();
        if !pre_init_error_result && event["session_id"] != self.session {
            return Err("runtime_scope_mismatch");
        }
        if let Some(reason) = assistant_failure(event)? {
            self.api_failure
                .get_or_insert((reason, tokio::time::Instant::now() + Duration::from_secs(3)));
            self.last_error_detail = Some(reason.into());
            return Ok(());
        }
        if self.api_failure.is_some() && event["type"] != "result" {
            return Ok(());
        }
        if self.api_failure.is_some() && event["is_error"] != true {
            return Err("runtime_attempt_effect_unknown");
        }
        if event["type"] == "system" && event["subtype"] == "init" {
            self.initialized = true;
            self.model = event["model"]
                .as_str()
                .filter(|model| {
                    !model.is_empty()
                        && model.len() <= 128
                        && model
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                        && !crate::manifest::contains_secret(model)
                })
                .map(str::to_owned);
            if self.summary_model.is_some()
                && (self.summary_model != self.model
                    || event
                        .get("tools")
                        .is_some_and(|v| v.as_array().is_none_or(|a| !a.is_empty())))
            {
                return Err("runtime_authority_changed");
            }
            return Ok(());
        }
        match event["type"].as_str() {
            Some("stream_event") if self.initialized => self.partial(&event["event"])?,
            Some("assistant") if self.initialized => self.assistant(&event["message"])?,
            Some("user") if self.initialized => self.tool_results(event)?,
            Some("result") => self.finish(event)?,
            Some("stream_event" | "assistant" | "user") => return Err("runtime_invalid_frame"),
            _ => {}
        }
        Ok(())
    }

    fn partial(&mut self, event: &Value) -> Result<(), &'static str> {
        if event["type"] == "message_start" {
            self.current_message = Some(
                wire_id(&event["message"]["id"])
                    .ok_or("runtime_invalid_frame")?
                    .into(),
            );
        } else if event["type"] == "content_block_delta"
            && let Some(message) = &self.current_message
            && let Some(index) = event["index"].as_u64()
        {
            let delta = &event["delta"];
            let observation = if let Some(text) = delta["text"]
                .as_str()
                .filter(|_| delta["type"] == "text_delta")
            {
                ClaudeObservation::Text(text.into())
            } else if let Some(text) = delta["thinking"]
                .as_str()
                .filter(|_| delta["type"] == "thinking_delta")
            {
                ClaudeObservation::Thinking {
                    index,
                    text: text.into(),
                }
            } else {
                return Ok(());
            };
            self.partial_blocks.insert((message.clone(), index));
            self.frames.push_back(observation);
        }
        Ok(())
    }

    fn assistant(&mut self, message: &Value) -> Result<(), &'static str> {
        let id = wire_id(&message["id"]).ok_or("runtime_invalid_frame")?;
        if !self.messages.insert(id.into()) {
            return Ok(());
        }
        let blocks = message["content"]
            .as_array()
            .ok_or("runtime_invalid_frame")?;
        for (index, block) in blocks.iter().enumerate() {
            let index = index as u64;
            if self.partial_blocks.remove(&(id.to_owned(), index)) {
                continue;
            }
            let observation = match block["type"].as_str() {
                Some("text") => block["text"]
                    .as_str()
                    .map(|text| ClaudeObservation::Text(text.into())),
                Some("thinking") => {
                    block["thinking"]
                        .as_str()
                        .map(|text| ClaudeObservation::Thinking {
                            index,
                            text: text.into(),
                        })
                }
                Some("tool_use") => {
                    let id = wire_id(&block["id"]).ok_or("runtime_invalid_frame")?;
                    let name = match block["name"].as_str() {
                        Some("Read") => "Read",
                        Some("Glob") => "Glob",
                        Some("Grep") => "Grep",
                        Some("LS") => "LS",
                        Some("Write") => "Write",
                        Some("Edit") => "Edit",
                        Some("Bash") => "Bash",
                        Some("PowerShell") => "PowerShell",
                        _ => "unsupported",
                    };
                    if self.proposals.contains_key(id) {
                        return Err("runtime_approval_replay");
                    }
                    let digest =
                        super::approval::digest(&block["input"]).ok_or("runtime_invalid_frame")?;
                    self.proposals.insert(id.into(), (name.into(), digest));
                    let sanitized = sanitize_claude_tool_input(&block["input"]);
                    if self.tool_inputs.len() < 128 {
                        self.tool_inputs.insert(id.into(), sanitized.clone());
                    }
                    if self.evidence_inputs.len() < 256 {
                        self.evidence_inputs.insert(id.into(), sanitized);
                    }
                    Some(ClaudeObservation::ToolProposed {
                        id: id.into(),
                        name,
                    })
                }
                _ => None,
            };
            self.frames.extend(observation);
        }
        Ok(())
    }

    fn tool_results(&mut self, event: &Value) -> Result<(), &'static str> {
        let content = &event["message"]["content"];
        let tool_use_result = event.get("tool_use_result");
        for block in content
            .as_array()
            .into_iter()
            .flatten()
            .filter(|b| b["type"] == "tool_result")
        {
            let id = wire_id(&block["tool_use_id"]).ok_or("runtime_invalid_frame")?;
            let input = self.evidence_inputs.remove(id);
            let (output_preview, exit_code) = extract_claude_tool_output(block, tool_use_result);
            if let Some((name, digest)) = self.approved.remove(id) {
                let succeeded = block["is_error"] != true;
                let fact = ProgressFact::settled(
                    &format!("claude.{name}"),
                    &json!({"inputDigest":digest}),
                    &json!({"status":if succeeded { "success" } else { "failed" },"output":block["content"]}),
                    id,
                );
                let decision = self.progress.settle_round(fact);
                if self.review_in_flight {
                    self.pending_progress
                        .push((self.progress.clone(), decision));
                } else {
                    let (identity, transcript) =
                        self.attempt.as_ref().ok_or("runtime_attempt_unavailable")?;
                    transcript.record_progress(identity, &self.progress, decision)?;
                }
                self.frames.push_back(ClaudeObservation::ToolResult {
                    id: id.into(),
                    name,
                    succeeded,
                    input,
                    output_preview,
                    exit_code,
                });
            } else if block["is_error"] != true {
                // A successful tool_result without a released hook decision
                // is a containment failure, even when the CLI claims success.
                return Err("runtime_unapproved_tool_result");
            } else if self.denied.remove(id) {
                let meta_input = self
                    .denied_meta
                    .remove(id)
                    .and_then(|(_, saved)| saved)
                    .or(input);
                self.frames.push_back(ClaudeObservation::ToolResult {
                    id: id.into(),
                    name: "denied",
                    succeeded: false,
                    input: meta_input,
                    output_preview,
                    exit_code,
                });
            }
            self.proposals.remove(id);
        }
        Ok(())
    }

    fn finish(&mut self, event: &Value) -> Result<(), &'static str> {
        self.review_in_flight = false;
        self.flush_pending_transcript()?;
        if !self.approved.is_empty() {
            return Err("runtime_attempt_effect_unknown");
        }
        let kind = event["subtype"].as_str().ok_or("runtime_invalid_frame")?;
        let success = self.initialized && clean_result(kind, event);
        let (identity, transcript) = self.attempt.as_ref().ok_or("runtime_attempt_unavailable")?;
        if let Some(usage) = event.get("usage").filter(|value| !value.is_null()) {
            let amounts = claude_usage(usage)?;
            self.observed_usage = Some(amounts.clone());
            let event_id = wire_id(&event["uuid"]).unwrap_or(&identity.attempt_id);
            let reference = event["total_cost_usd"]
                .as_f64()
                .filter(|v| v.is_finite() && *v >= 0.0);
            self.observed_reference = reference;
            let mut actual = identity.clone();
            actual.model.clone_from(&self.model);
            transcript.report_usage(
                &actual,
                &self.session,
                Some(event_id),
                peer_protocol::RuntimeTurnUsage {
                    provider_request_count: self.messages.len() as u64,
                    amounts,
                    request_breakdown: Vec::new(),
                },
                reference,
            )?;
        }
        if !success {
            self.last_error_detail = self
                .api_failure
                .take()
                .map(|(reason, _)| reason.to_owned())
                .or_else(|| extract_claude_error_detail(event));
        }
        transcript.finish(
            identity,
            if success { "completed" } else { "failed" },
            &self.session,
        )?;
        self.attempt = None;
        self.frames.push_back(ClaudeObservation::Completed {
            success,
            result: success
                .then(|| event["result"].as_str().map(str::to_owned))
                .flatten(),
        });
        Ok(())
    }

    pub async fn stop(&mut self) -> Result<(), &'static str> {
        if self.closed {
            return Ok(());
        }
        self.review_in_flight = false;
        let _ = self.flush_pending_transcript();
        for frame in std::mem::take(&mut self.frames) {
            if let ClaudeObservation::Approval(request) = frame {
                let _ =
                    tokio::time::timeout(Duration::from_millis(25), self.decide(*request, false))
                        .await;
            }
        }
        for request in std::mem::take(&mut self.deferred_approvals) {
            let _ =
                tokio::time::timeout(Duration::from_millis(25), self.decide(*request, false)).await;
        }
        let active = self.attempt.is_some();
        if active {
            let _ = tokio::time::timeout(Duration::from_millis(45), self.cli.send(&json!({
                "type":"control_request","request_id":Uuid::new_v4().to_string(),"request":{"subtype":"interrupt"},
            }))).await;
        }
        self.cli
            .stop_with_budget(if active {
                Duration::from_millis(400)
            } else {
                PROBE_CLEANUP_BUDGET
            })
            .await
            .map_err(|_| "runtime_stop_unconfirmed")?;
        self.closed = true;
        if let Some((identity, transcript)) = self.attempt.take() {
            transcript.finish(&identity, "effect_unknown", &self.session)?;
        }
        Ok(())
    }
}

fn wire_id(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| {
        !text.is_empty()
            && text.len() <= 128
            && text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
    })
}

fn claude_usage(usage: &Value) -> Result<UsageAmounts, &'static str> {
    let required = |key: &str| usage[key].as_u64().ok_or("runtime_invalid_usage");
    let optional = |key: &str| {
        if usage[key].is_null() {
            Ok(0)
        } else {
            required(key)
        }
    };
    super::turn::amounts(
        peer_protocol::driver_ir::UsageAccountingMode::SeparateCache,
        required("input_tokens")?,
        required("output_tokens")?,
        optional("cache_read_input_tokens")?,
        optional("cache_creation_input_tokens")?,
    )
    .ok_or("runtime_invalid_usage")
}

fn clip_str(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn known_claude_tool_name(name: &str) -> &'static str {
    match name {
        "Read" => "Read",
        "Glob" => "Glob",
        "Grep" => "Grep",
        "LS" => "LS",
        "Write" => "Write",
        "Edit" => "Edit",
        "Bash" => "Bash",
        "PowerShell" => "PowerShell",
        _ => "unsupported",
    }
}

pub(super) fn summarize_claude_input(tool: &str, input: Option<&Value>) -> Option<String> {
    let input = input?;
    let raw = match tool {
        "Bash" | "PowerShell" => input["command"].as_str(),
        "Read" | "Write" | "Edit" => input["file_path"].as_str(),
        "Glob" | "Grep" | "LS" => input["pattern"]
            .as_str()
            .or_else(|| input["path"].as_str())
            .or_else(|| input["glob"].as_str()),
        _ => input["command"]
            .as_str()
            .or_else(|| input["file_path"].as_str())
            .or_else(|| input["path"].as_str()),
    }?;
    let redacted = peer_store::memory_markdown::redact_credential_text(raw);
    let single_line: String = redacted
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let trimmed = single_line.trim();
    (!trimmed.is_empty()).then(|| clip_str(trimmed, 240).to_owned())
}

fn extract_claude_tool_output(
    block: &Value,
    tool_use_result: Option<&Value>,
) -> (Option<String>, Option<i32>) {
    let exit_code = block
        .get("exitCode")
        .or_else(|| block.get("exit_code"))
        .or_else(|| tool_use_result.and_then(|r| r.get("exitCode").or_else(|| r.get("exit_code"))))
        .and_then(Value::as_i64)
        .and_then(|code| i32::try_from(code).ok());
    let mut parts = Vec::new();
    match &block["content"] {
        Value::String(s) if !s.trim().is_empty() => parts.push(s.as_str().to_owned()),
        Value::Array(items) => {
            for item in items.iter().take(16) {
                if let Some(text) = item["text"].as_str().filter(|s| !s.trim().is_empty()) {
                    parts.push(text.to_owned());
                }
            }
        }
        _ => {}
    }
    if parts.is_empty()
        && let Some(res) = tool_use_result
    {
        if let Some(stdout) = res["stdout"].as_str().filter(|s| !s.trim().is_empty()) {
            parts.push(stdout.to_owned());
        }
        if let Some(stderr) = res["stderr"].as_str().filter(|s| !s.trim().is_empty()) {
            parts.push(stderr.to_owned());
        }
    }
    let preview = if parts.is_empty() {
        None
    } else {
        let joined = parts.join("\n");
        let redacted = peer_store::memory_markdown::redact_credential_text(&joined);
        let cleaned: String = redacted
            .chars()
            .filter(|ch| !ch.is_control() || matches!(ch, '\n' | '\r' | '\t'))
            .collect();
        let trimmed = cleaned.trim();
        if trimmed.is_empty() {
            None
        } else if trimmed.len() <= 512 {
            Some(trimmed.to_owned())
        } else {
            let head = clip_str(trimmed, 300);
            let mut tail_start = trimmed.len().saturating_sub(200);
            while tail_start < trimmed.len() && !trimmed.is_char_boundary(tail_start) {
                tail_start += 1;
            }
            Some(format!("{head} ... {}", &trimmed[tail_start..]))
        }
    };
    (preview, exit_code)
}

fn sanitize_claude_tool_input(input: &Value) -> Value {
    let Some(map) = input.as_object() else {
        return json!({});
    };
    let mut out = serde_json::Map::new();
    for (key, value) in map.iter().take(16) {
        match value {
            Value::String(s) => {
                let redacted = peer_store::memory_markdown::redact_credential_text(s);
                if crate::manifest::contains_high_confidence_secret(&redacted)
                    || (redacted == *s && crate::manifest::contains_secret(&redacted))
                {
                    out.insert(key.clone(), json!("[redacted]"));
                } else {
                    out.insert(key.clone(), json!(clip_str(&redacted, 512)));
                }
            }
            Value::Number(_) | Value::Bool(_) | Value::Null => {
                out.insert(key.clone(), value.clone());
            }
            other => {
                let raw = other.to_string();
                let text = peer_store::memory_markdown::redact_credential_text(&raw);
                if crate::manifest::contains_high_confidence_secret(&text)
                    || (text == raw && crate::manifest::contains_secret(&text))
                {
                    out.insert(key.clone(), json!("[redacted]"));
                } else {
                    out.insert(key.clone(), json!(clip_str(&text, 512)));
                }
            }
        }
    }
    Value::Object(out)
}

fn assistant_failure(event: &Value) -> Result<Option<&'static str>, &'static str> {
    if event["type"] != "assistant"
        || (event["error"].is_null()
            && event["api_error"].is_null()
            && event["is_api_error_message"] != true)
    {
        return Ok(None);
    }
    let code = event["error"]
        .as_str()
        .or_else(|| event["api_error"].as_str())
        .ok_or("runtime_invalid_frame")?;
    Ok(Some(match code {
        "authentication_failed" | "no_credential" => "authentication failed",
        _ if event["api_error"] == "no_credential" => "authentication failed",
        "billing_error" => "billing error",
        "rate_limit" | "rate_limit_error" => "rate limit",
        "invalid_request" | "invalid_request_error" => "invalid request",
        "server_error" => "server error",
        _ => "Claude API error",
    }))
}

fn extract_claude_error_detail(event: &Value) -> Option<String> {
    let raw = event["result"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            event["errors"].as_array().and_then(|arr| {
                let joined: Vec<&str> = arr
                    .iter()
                    .filter_map(|v| {
                        v.as_str()
                            .or_else(|| v["message"].as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    })
                    .collect();
                (!joined.is_empty()).then(|| joined.join("; "))
            })
        })?;
    if crate::manifest::contains_secret(&raw) {
        return Some("[redacted]".to_owned());
    }
    Some(clip_str(&raw, 1024).to_owned())
}

fn safe_discovery_pattern(text: &str, is_path_glob: bool) -> bool {
    let trimmed = text.trim();
    if trimmed.contains(['\r', '\n', '\0']) {
        return false;
    }
    if trimmed.contains("..") {
        return false;
    }
    if is_path_glob {
        if trimmed.starts_with(['/', '\\', '~']) || Path::new(trimmed).is_absolute() {
            return false;
        }
        if trimmed.as_bytes().get(1) == Some(&b':') {
            return false;
        }
    }
    if protected_runtime_path(Path::new(trimmed)) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    for forbidden in [
        ".ssh",
        ".aws",
        ".git",
        ".claude",
        ".peer-agent",
        ".netrc",
        "id_rsa",
        "credentials.json",
        "credentials.vault.json",
        ".git-credentials",
    ] {
        if lower.contains(forbidden) {
            return false;
        }
    }
    !lower.contains(".env")
        || lower.contains(".env.example")
        || lower.contains(".env.sample")
        || lower.contains(".env.template")
}

fn clean_result(kind: &str, event: &Value) -> bool {
    kind == "success" && event["is_error"] == false && event["error"].is_null()
}
#[test]
fn conflicting_results_fail_closed() {
    for result in [
        json!({"is_error":true}),
        json!({"is_error":false,"error":"late failure"}),
        Value::Null,
    ] {
        assert!(!clean_result("success", &result))
    }
    assert!(clean_result("success", &json!({"is_error":false})));
}

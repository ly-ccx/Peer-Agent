//! One admitted attempt on a managed checkout. Bridge providers own their
//! respective calls and return an observation only after the host settles it.
use super::*;
use crate::{
    CancellationToken, conversation_host::DirectTurnToolExecutor, manifest::FrozenRuntimeInstance,
    providers::CapabilityProvider,
};
use peer_protocol::runtime_harness::{RuntimeBinding, RuntimeFrozenIdentity, RuntimeKind};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

const MAX_FACT_SUMMARY_BYTES: usize = 240;
const MAX_FACT_PREVIEW_BYTES: usize = 512;
const MAX_FACT_TOUCHED_PATHS: usize = 32;
const MAX_TRACKED_TOOL_ITEMS: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExternalToolOutcome {
    Success,
    Failed,
    Denied,
    Unknown,
}

impl ExternalToolOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failed => "failed",
            Self::Denied => "denied",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalToolFact {
    pub tool_call_id: String,
    pub tool_name: String,
    pub capability_id: String,
    pub status: ExternalToolOutcome,
    pub summary: String,
    pub exit_code: Option<i32>,
    pub output_preview: Option<String>,
    pub touched_paths: Vec<String>,
}

pub struct WorkerTransport<'a> {
    pub home: &'a Path,
    pub primary: Option<&'a Path>,
    pub cwd: &'a Path,
    pub instance: &'a FrozenRuntimeInstance,
    pub binding: &'a RuntimeBinding,
    pub permissions: RuntimePermissionTranslator,
    pub resume: Option<String>,
    pub unknown_outcome: bool,
    pub attachment_root: Option<PathBuf>,
    pub verified_read_roots: Vec<PathBuf>,
}

/// Host-enforced read-only command approval scope for Codex `ReadOnly` workers:
/// admits ONLY commands passing `peer_policy::classify_readonly_command_with_roots`
/// whose `cwd` resolves inside `workspace` or `verified_read_roots`. All
/// `fileChange`, write, network, and secret-access requests are unconditionally denied.
pub(crate) struct ReadOnlyCommandScope {
    workspace: PathBuf,
    verified_read_roots: Vec<PathBuf>,
}

impl ReadOnlyCommandScope {
    pub(crate) fn new(workspace: &Path, verified_read_roots: &[PathBuf]) -> Self {
        Self {
            workspace: workspace
                .canonicalize()
                .unwrap_or_else(|_| workspace.to_path_buf()),
            verified_read_roots: verified_read_roots
                .iter()
                .filter(|r| peer_policy::current_read_root(r))
                .cloned()
                .collect(),
        }
    }

    pub(crate) fn covers(&self, proposed: &Value) -> bool {
        super::codex_approval::is_readonly_inspection(
            &self.workspace,
            proposed,
            &self.verified_read_roots,
        )
    }
}

enum CodexWorkerScope {
    Write(Box<super::WorkerCheckout>),
    ReadOnly(ReadOnlyCommandScope),
}

pub(crate) fn codex_open_resume(
    stored: Option<&str>,
    unknown: bool,
    reopen: bool,
) -> Result<Option<String>, &'static str> {
    if unknown {
        return Err("unknown_outcome");
    }
    if reopen {
        return Ok(None);
    }
    Ok(stored
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned))
}

/// Boundaries reported by the driver. They carry no authorization or tool result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkerClockEvent {
    Dispatched,
    ApprovalStarted,
    ApprovalFinished,
    Settled,
}

pub enum WorkerObservation {
    Timing(WorkerClockEvent),
    Text(String),
    Thinking(String),
    PermissionDenied {
        id: Option<String>,
        denial: super::AcpPermissionDenial,
    },
    ProtocolTerminal(&'static str),
    Tool {
        id: String,
        name: String,
        state: String,
        summary: Option<String>,
    },
    ToolFact(ExternalToolFact),
}

pub enum WorkerBridge {
    Codex(CodexApprovalBridge),
    Claude(ClaudeApprovalBridge),
    Acp(AcpApprovalBridge),
}

impl WorkerBridge {
    pub fn new(kind: RuntimeKind) -> Result<Self, &'static str> {
        match kind {
            RuntimeKind::Codex => Ok(Self::Codex(CodexApprovalBridge::for_worker(None))),
            RuntimeKind::ClaudeCode => Ok(Self::Claude(ClaudeApprovalBridge::default())),
            RuntimeKind::Acp => Ok(Self::Acp(AcpApprovalBridge::worker())),
            RuntimeKind::Peer => Err("runtime_instance_manifest_mismatch"),
        }
    }

    pub fn with_access(
        kind: RuntimeKind,
        level: peer_protocol::LocalAccessLevel,
    ) -> Result<Self, &'static str> {
        Self::with_access_and_mode(kind, level, false)
    }

    pub fn with_access_and_mode(
        kind: RuntimeKind,
        level: peer_protocol::LocalAccessLevel,
        read_only: bool,
    ) -> Result<Self, &'static str> {
        match kind {
            RuntimeKind::Codex => Ok(Self::Codex(if read_only {
                CodexApprovalBridge::for_worker_readonly(Some(level))
            } else {
                CodexApprovalBridge::for_worker(Some(level))
            })),
            RuntimeKind::ClaudeCode => Ok(Self::Claude(ClaudeApprovalBridge::default())),
            RuntimeKind::Acp => Ok(Self::Acp(AcpApprovalBridge::worker())),
            RuntimeKind::Peer => Err("runtime_instance_manifest_mismatch"),
        }
    }

    /// A managed Bot stays sandboxed when its worker runs in a separate
    /// checkout. The checkout path itself does not identify the Bot.
    pub fn with_managed_bot_sandbox(self, managed: bool) -> Self {
        match self {
            Self::Codex(b) => Self::Codex(b.with_managed_bot_sandbox(managed)),
            Self::Acp(b) => Self::Acp(b.with_managed_bot_sandbox(managed)),
            Self::Claude(b) => Self::Claude(b.with_managed_bot_sandbox(managed)),
        }
    }

    pub fn set_verified_read_roots(&self, roots: Vec<PathBuf>) {
        match self {
            Self::Codex(bridge) => bridge.set_verified_read_roots(roots),
            Self::Acp(bridge) => bridge.set_verified_read_roots(roots),
            Self::Claude(_) => {}
        }
    }

    pub fn projection(&self) -> (Vec<String>, Box<dyn CapabilityProvider>) {
        match self {
            Self::Codex(bridge) => (
                CodexApprovalBridge::capabilities().into(),
                Box::new(bridge.clone()),
            ),
            Self::Claude(bridge) => (
                ClaudeApprovalBridge::capabilities().into(),
                Box::new(bridge.clone()),
            ),
            Self::Acp(bridge) => (AcpApprovalBridge::capabilities().into(), bridge.provider()),
        }
    }
}

type FreezeWorker<'a> =
    dyn FnMut(&RuntimeFrozenIdentity, &str) -> Result<(), &'static str> + Send + 'a;

pub struct WorkerEpisode<'a, 'host> {
    pub tools: Option<&'a mut DirectTurnToolExecutor<'host>>,
    pub identity: RuntimeFrozenIdentity,
    pub transcript: HarnessTranscript,
    pub prompt: &'a str,
    pub prompt_without_control: Option<Result<&'a str, &'static str>>,
    pub cancel: &'a CancellationToken,
    pub authority: &'a (dyn Fn() -> bool + Send + Sync),
    pub authority_check: Option<&'a (dyn Fn() -> super::authority::AuthorityCheck + Send + Sync)>,
    pub freeze: &'a mut FreezeWorker<'a>,
    pub observe: &'a mut (dyn FnMut(WorkerObservation) + Send),
}

#[derive(Debug)]
pub struct WorkerSteerCommand {
    pub delivery_id: String,
    pub text: String,
    pub images: Vec<super::ExternalImageAttachment>,
    pub ack_tx: tokio::sync::oneshot::Sender<Result<(), &'static str>>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum WorkerCompletion {
    Completed,
    Failed,
    Cancelled,
    Interrupted(&'static str),
}

tokio::task_local! {
    /// Host-recorded reason why a worker run's cancellation token was triggered.
    pub static WORKER_CANCEL_CAUSE: std::sync::Arc<std::sync::Mutex<Option<&'static str>>>;
}

/// Record a host cancellation cause for the currently scoped worker task.
pub fn record_worker_cancel_cause(
    slot: &std::sync::Arc<std::sync::Mutex<Option<&'static str>>>,
    cause: &'static str,
) {
    if let Ok(mut guard) = slot.lock()
        && guard.is_none()
    {
        *guard = Some(cause);
    }
}

/// Read the recorded host cancellation cause (if any) from the current task scope.
pub fn current_worker_cancel_cause() -> Option<&'static str> {
    WORKER_CANCEL_CAUSE
        .try_with(|slot| slot.lock().ok().and_then(|g| *g))
        .ok()
        .flatten()
}

fn revoked_authority_result(
    reason: &'static str,
    result: Result<WorkerCompletion, &'static str>,
) -> Result<WorkerCompletion, &'static str> {
    match result {
        Ok(
            WorkerCompletion::Completed
            | WorkerCompletion::Cancelled
            | WorkerCompletion::Interrupted(_),
        ) => Err(reason),
        other => other,
    }
}

async fn drive_episode<T>(
    tools: Option<&mut DirectTurnToolExecutor<'_>>,
    engine: impl std::future::Future<Output = T>,
) -> T {
    match tools {
        Some(tools) => drive_managed_engine(tools, engine).await,
        None => engine.await,
    }
}
impl WorkerTransport<'_> {
    pub async fn run(
        &self,
        bridge: &WorkerBridge,
        episode: WorkerEpisode<'_, '_>,
    ) -> Result<WorkerCompletion, &'static str> {
        self.run_with_steer(bridge, episode, None).await
    }

    pub async fn run_with_steer(
        &self,
        bridge: &WorkerBridge,
        episode: WorkerEpisode<'_, '_>,
        steer_rx: Option<tokio::sync::mpsc::UnboundedReceiver<WorkerSteerCommand>>,
    ) -> Result<WorkerCompletion, &'static str> {
        // A legacy receiver carries text, not a consumed dispatch bound to the
        // original engine connection. Do not stage it, even during approval.
        if steer_rx.is_some() {
            return Err("worker_delivery_unconfirmed");
        }
        if episode.transcript.tool_free() != episode.tools.is_none()
            || (episode.tools.is_none()
                && (self.resume.is_some()
                    || self.permissions != RuntimePermissionTranslator::ReadOnly
                    || super::launch_resources::control_endpoint().is_some()
                    || super::launch_resources::cli_active()))
        {
            return Err("runtime_authority_changed");
        }
        let (authority, authority_check, cancel) =
            (episode.authority, episode.authority_check, episode.cancel);
        if cancel.is_cancelled() {
            return Ok(WorkerCompletion::Cancelled);
        }
        let mut guard = match authority_check {
            Some(check) => AuthorityGuard::subscribe_checked(
                self.home,
                episode.transcript.workspace_id(),
                check,
            )?,
            None => {
                AuthorityGuard::subscribe(self.home, episode.transcript.workspace_id(), authority)?
            }
        };
        let run = async {
            match bridge {
                WorkerBridge::Codex(bridge) => Box::pin(self.codex(bridge, episode)).await,
                WorkerBridge::Claude(bridge) => Box::pin(self.claude(bridge, episode)).await,
                WorkerBridge::Acp(bridge) => Box::pin(self.acp(bridge, episode)).await,
            }
        };
        tokio::pin!(run);
        if let Some(check) = authority_check {
            tokio::select! {
                biased;
                reason = guard.revoked_checked(check) => {
                    cancel.cancel();
                    // Drain the bridge before returning. A cancel signal is no stop receipt.
                    revoked_authority_result(reason, run.await)
                }
                result = &mut run => {
                    if matches!(result, Ok(WorkerCompletion::Completed)) {
                        guard.revalidate_checked(check)?;
                    }
                    result
                },
            }
        } else {
            tokio::select! {
                biased;
                _ = guard.revoked(authority) => {
                    cancel.cancel();
                    // Drain the bridge before returning. A cancel signal is no stop receipt.
                    revoked_authority_result("runtime_authority_changed", run.await)
                }
                result = &mut run => {
                    if matches!(result, Ok(WorkerCompletion::Completed)) {
                        guard.revalidate(authority)?;
                    }
                    result
                },
            }
        }
    }

    async fn codex(
        &self,
        bridge: &CodexApprovalBridge,
        mut episode: WorkerEpisode<'_, '_>,
    ) -> Result<WorkerCompletion, &'static str> {
        let mut lease = tokio::select! {
            _ = episode.cancel.cancelled() => return Ok(WorkerCompletion::Cancelled),
            result = Box::pin(CodexLease::acquire(self.home, self.cwd, self.instance, self.binding,
                self.permissions.peer_native())) => result.map_err(|error| error.code)?,
        };
        let driver = lease.driver();
        driver.set_verified_read_roots(self.verified_read_roots.clone());
        bridge.set_verified_read_roots(self.verified_read_roots.clone());
        let run = async {
            let resume = codex_open_resume(self.resume.as_deref(), self.unknown_outcome, false)?;
            if !(episode.authority)() {
                return Err("runtime_authority_changed");
            }
            let opened = match driver
                .drive(CodexOperation::Open {
                    model: self.binding.model.clone(),
                    resume: resume.clone(),
                })
                .await
            {
                Err(_) if resume.is_some() => {
                    if !(episode.authority)() {
                        return Err("runtime_authority_changed");
                    }
                    driver
                        .drive(CodexOperation::Open {
                            model: self.binding.model.clone(),
                            resume: codex_open_resume(self.resume.as_deref(), false, true)?,
                        })
                        .await?
                }
                other => other?,
            };
            let CodexObservation::Thread { id, model, effort, .. } = opened else {
                return Err("runtime_invalid_frame");
            };
            episode.identity.model = Some(model);
            episode.identity.effort = episode.identity.effort.or(effort);
            let scope = std::sync::Mutex::new(
                if self.permissions == RuntimePermissionTranslator::ReadOnly {
                    CodexWorkerScope::ReadOnly(ReadOnlyCommandScope::new(
                        self.cwd,
                        &self.verified_read_roots,
                    ))
                } else {
                    CodexWorkerScope::Write(Box::new(
                        episode
                            .tools
                            .as_deref()
                            .ok_or("runtime_checkout_unverified")?
                            .codex_checkout(&episode.identity, self.primary)?,
                    ))
                },
            );
            let identity = episode.identity.clone();
            (episode.freeze)(&episode.identity, &id)?;
            if episode.cancel.is_cancelled() || !(episode.authority)() {
                return Ok(WorkerCompletion::Cancelled);
            }
            driver
                .drive(CodexOperation::Start {
                    identity: Box::new(episode.identity),
                    transcript: Box::new(episode.transcript),
                    input: episode.prompt.to_owned(),
                    images: Vec::new(),
                })
                .await?;
            (episode.observe)(WorkerObservation::Timing(WorkerClockEvent::Dispatched));
            let mut collector = CodexFactCollector::default();
            loop {
                let event = tokio::select! {
                    _ = episode.cancel.cancelled() => {
                        driver.cancel_turn().await?;
                        return Ok(WorkerCompletion::Cancelled);
                    },
                    event = drive_episode(episode.tools.as_deref_mut(), driver.drive(CodexOperation::Next)) => event?,
                };
                match event {
                    CodexObservation::Completed { status, .. } => {
                        return Ok(match status.as_str() {
                            "completed" => WorkerCompletion::Completed,
                            "interrupted" if episode.cancel.is_cancelled() => {
                                WorkerCompletion::Cancelled
                            }
                            "interrupted" => WorkerCompletion::Interrupted("engine_interrupted"),
                            _ => WorkerCompletion::Failed,
                        });
                    }
                    CodexObservation::Delta(text) => {
                        (episode.observe)(WorkerObservation::Text(text))
                    }
                    CodexObservation::ReasoningSummaryDelta { delta, .. } => {
                        (episode.observe)(WorkerObservation::Thinking(delta));
                    }
                    CodexObservation::Approval { ticket, item, .. } => {
                        if !(episode.authority)() {
                            return Err("runtime_authority_changed");
                        }
                        let tools = episode.tools.as_deref_mut().ok_or("task_turn_tools_denied")?;
                        (episode.observe)(WorkerObservation::Timing(WorkerClockEvent::ApprovalStarted));
                        let mut on_nested = |nested| collector.observe(nested, episode.observe);
                        if let Some(event) = bridge
                            .review_checked(
                                driver,
                                tools,
                                ticket,
                                item,
                                episode.cancel,
                                &mut on_nested,
                                &|proposed| {
                                    (episode.authority)()
                                        && scope.lock().ok().is_some_and(|s| match &*s {
                                            CodexWorkerScope::Write(checkout) => {
                                                checkout.covers(&identity, self.cwd, proposed)
                                            }
                                            CodexWorkerScope::ReadOnly(ro) => ro.covers(proposed),
                                        })
                                },
                            )
                            .await?
                        {
                            collector.observe(event, episode.observe);
                        }
                        (episode.observe)(WorkerObservation::Timing(WorkerClockEvent::ApprovalFinished));
                    }
                    // An approved item settles inside review_checked. Unmediated
                    // completion cannot prove an Ask grant, even for a live CLI.
                    CodexObservation::Item{completed:true,ref item}
                        if self.permissions==RuntimePermissionTranslator::Ask
                        && matches!(item["type"].as_str(),Some("fileChange"|"commandExecution"))
                        && item["status"]!="declined" => return Err("runtime_approval_missing"),
                    event => collector.observe(event, episode.observe),
                }
            }
        }
        .await;
        (episode.observe)(WorkerObservation::Timing(WorkerClockEvent::Settled));
        revoke_managed_launch();
        let reusable = episode.tools.is_some() && codex_lease_reusable(&run);
        lease.finish(reusable).await?;
        run
    }

    async fn claude(
        &self,
        bridge: &ClaudeApprovalBridge,
        mut episode: WorkerEpisode<'_, '_>,
    ) -> Result<WorkerCompletion, &'static str> {
        let summary = episode.transcript.is_handoff_summary();
        let mut driver = tokio::select! {
            _ = episode.cancel.cancelled() => return Ok(WorkerCompletion::Cancelled),
            result = async {
                let launch = admit_claude_instance(self.instance, self.binding).await.map_err(|error| error.code)?;
                if self.unknown_outcome {
                    return Err("unknown_outcome");
                }
                let resume = self
                    .resume
                    .as_deref()
                    .and_then(|value| uuid::Uuid::parse_str(value).ok());
                if summary {
                    if self.attachment_root.is_some() || !self.verified_read_roots.is_empty() {
                        return Err("runtime_authority_changed");
                    }
                    return ClaudeStreamJsonDriver::connect_summary(launch, self.instance, self.cwd, self.home,
                        self.binding.model.as_deref().ok_or("runtime_authority_changed")?).await;
                }
                ClaudeStreamJsonDriver::connect_worker(
                    launch.with_approval_bridge(bridge),
                    self.instance,
                    self.cwd,
                    self.home,
                    self.permissions,
                    resume,
                )
                .await
            } => result?,
        };
        if let Some(att_root) = self.attachment_root.clone() {
            driver.set_attachment_read_root(att_root);
        }
        driver.set_verified_read_roots(self.verified_read_roots.clone());
        apply_claude_binding(&mut episode.identity, self.binding);
        let task = episode.transcript.tool_free();
        let mut collector = ClaudeWorkerCollector::new(task);
        let run = async {
            (episode.freeze)(&episode.identity, driver.session_id())?;
            if episode.cancel.is_cancelled() || !(episode.authority)() {
                return Ok(WorkerCompletion::Cancelled);
            }
            driver
                .start(episode.identity, episode.transcript, episode.prompt, &[])
                .await?;
            (episode.observe)(WorkerObservation::Timing(WorkerClockEvent::Dispatched));
            loop {
                match drive_episode(episode.tools.as_deref_mut(), driver.next(episode.cancel))
                    .await?
                {
                    ClaudeObservation::Completed { success, result } => {
                        if summary
                            && (driver.observed_model() != self.binding.model.as_deref()
                                || (success
                                    && result.as_deref().is_none_or(|v| v.trim().is_empty())))
                        {
                            return Err("runtime_authority_changed");
                        }
                        return Ok(collector.finish(success, result, episode.observe));
                    }
                    ClaudeObservation::Text(text) if task => {
                        if summary {
                            // A successful summary needs a complete terminal result. Its
                            // physical frame limit applies, not the task JSON limit.
                            if collector.streamed.len().saturating_add(text.len())
                                > super::process::REQUEST_LIMIT
                            {
                                return Err("runtime_frame_limit");
                            }
                            collector.streamed.push_str(&text);
                        } else {
                            collector.push_task_text(&text)?;
                        }
                    }
                    ClaudeObservation::ToolProposed { .. } | ClaudeObservation::Approval(_)
                        if summary =>
                    {
                        return Err("task_turn_tools_denied");
                    }
                    ClaudeObservation::ToolProposed { id, name } => {
                        let input = driver.take_tool_input(&id);
                        collector.observe(
                            ClaudeObservation::ToolProposed { id, name },
                            input,
                            episode.observe,
                        );
                    }
                    ClaudeObservation::Approval(request) => {
                        if !(episode.authority)() {
                            return Err("runtime_authority_changed");
                        }
                        (episode.observe)(WorkerObservation::Timing(
                            WorkerClockEvent::ApprovalStarted,
                        ));
                        let mut observe = |event| collector.observe(event, None, episode.observe);
                        bridge
                            .review(
                                &mut driver,
                                episode
                                    .tools
                                    .as_deref_mut()
                                    .ok_or("task_turn_tools_denied")?,
                                *request,
                                episode.cancel,
                                episode.authority,
                                &mut observe,
                            )
                            .await?;
                        (episode.observe)(WorkerObservation::Timing(
                            WorkerClockEvent::ApprovalFinished,
                        ));
                    }
                    observation => collector.observe(observation, None, episode.observe),
                }
            }
        }
        .await;
        (episode.observe)(WorkerObservation::Timing(WorkerClockEvent::Settled));
        revoke_managed_launch();
        driver.stop().await?;
        run
    }

    async fn acp(
        &self,
        bridge: &AcpApprovalBridge,
        mut episode: WorkerEpisode<'_, '_>,
    ) -> Result<WorkerCompletion, &'static str> {
        let mut lease = tokio::select! {
            _ = episode.cancel.cancelled() => return Ok(WorkerCompletion::Cancelled),
            result = Box::pin(AcpLease::acquire(self.home, self.cwd, self.instance, self.binding)) => result?,
        };
        let driver = lease.driver();
        bridge.set_verified_read_roots(self.verified_read_roots.clone());
        let run = async {
            if self.unknown_outcome {
                return Err("unknown_outcome");
            }
            if super::launch_resources::control_endpoint().is_some()
                && !driver.has_managed_control()
            {
                return Err("runtime_control_http_unavailable");
            }
            let prompt = if driver.has_managed_control() {
                episode.prompt
            } else {
                episode
                    .prompt_without_control
                    .unwrap_or(Ok(episode.prompt))?
            };
            if !(episode.authority)() {
                return Err("runtime_authority_changed");
            }
            let opened = driver
                .open(
                    self.resume.as_deref(),
                    self.binding
                        .model
                        .as_deref()
                        .or(episode.identity.model.as_deref()),
                    self.binding
                        .effort
                        .as_deref()
                        .or(episode.identity.effort.as_deref()),
                )
                .await?;
            episode.identity.model = opened.model;
            if opened.effort.is_some() {
                episode.identity.effort = opened.effort;
            }
            let prepared = driver.prepare_prompt(episode.identity, prompt, &[])?;
            (episode.freeze)(prepared.identity(), prepared.session())?;
            if episode.cancel.is_cancelled() || !(episode.authority)() {
                return Ok(WorkerCompletion::Cancelled);
            }
            prepared.send(episode.transcript).await?;
            (episode.observe)(WorkerObservation::Timing(WorkerClockEvent::Dispatched));
            let mut acp_collector = AcpFactCollector::default();
            loop {
                let event = tokio::select! {
                    _ = episode.cancel.cancelled() => {
                        driver.cancel().await?;
                        return Ok(WorkerCompletion::Cancelled);
                    },
                    event = drive_episode(episode.tools.as_deref_mut(), driver.next()) => event?,
                };
                match event {
                    AcpEvent::Completed { reason } => {
                        let (reason, completion) = acp_terminal(
                            &reason,
                            acp_collector.reply.awaiting_reply(),
                            episode.cancel.is_cancelled(),
                        );
                        (episode.observe)(WorkerObservation::ProtocolTerminal(reason));
                        return Ok(completion);
                    }
                    AcpEvent::Permission(request) => {
                        if !(episode.authority)() {
                            return Err("runtime_authority_changed");
                        }
                        let tools = episode
                            .tools
                            .as_deref_mut()
                            .ok_or("task_turn_tools_denied")?;
                        (episode.observe)(WorkerObservation::Timing(
                            WorkerClockEvent::ApprovalStarted,
                        ));
                        let mut on_nested = |event| acp_collector.observe(event, episode.observe);
                        bridge
                            .review_observed(
                                driver,
                                tools,
                                request,
                                self.permissions.generic_acp(),
                                episode.cancel,
                                &mut on_nested,
                            )
                            .await?;
                        (episode.observe)(WorkerObservation::Timing(
                            WorkerClockEvent::ApprovalFinished,
                        ));
                    }
                    event => acp_collector.observe(event, episode.observe),
                }
            }
        }
        .await;
        (episode.observe)(WorkerObservation::Timing(WorkerClockEvent::Settled));
        revoke_managed_launch();
        let reusable = episode.tools.is_some() && codex_lease_reusable(&run);
        lease.finish(reusable).await?;
        run
    }
}

struct ClaudeWorkerCollector {
    task: bool,
    streamed: String,
    last_segment_streamed: String,
    saw_streamed_text: bool,
    streamed_truncated: bool,
    denied_ids: BTreeSet<String>,
}

impl ClaudeWorkerCollector {
    fn new(task: bool) -> Self {
        Self {
            task,
            streamed: String::new(),
            last_segment_streamed: String::new(),
            saw_streamed_text: false,
            streamed_truncated: false,
            denied_ids: BTreeSet::new(),
        }
    }

    fn push_task_text(&mut self, text: &str) -> Result<(), &'static str> {
        if self.streamed.len().saturating_add(text.len()) > 65536 {
            return Err("task_turn_reply_too_large");
        }
        self.streamed.push_str(text);
        Ok(())
    }

    fn observe(
        &mut self,
        event: ClaudeObservation,
        proposed_input: Option<Value>,
        observe: &mut dyn FnMut(WorkerObservation),
    ) {
        match event {
            ClaudeObservation::Text(text) => {
                if !self.task {
                    self.saw_streamed_text = true;
                    if self.streamed.len().saturating_add(text.len()) <= 65536 {
                        self.streamed.push_str(&text);
                    } else {
                        self.streamed_truncated = true;
                    }
                    if self.last_segment_streamed.len().saturating_add(text.len()) <= 65536 {
                        self.last_segment_streamed.push_str(&text);
                    }
                }
                observe(WorkerObservation::Text(text));
            }
            ClaudeObservation::Thinking { text, .. } => {
                observe(WorkerObservation::Thinking(text));
            }
            ClaudeObservation::ToolProposed { id, name } => {
                self.last_segment_streamed.clear();
                let tool_name = format!("claude.{name}");
                let summary = proposed_input
                    .as_ref()
                    .map(|input| claude_tool_summary(name, &tool_name, Some(input)));
                observe(WorkerObservation::Tool {
                    id,
                    name: tool_name,
                    state: "running".into(),
                    summary,
                });
            }
            ClaudeObservation::ToolDenied {
                id,
                name,
                input,
                reason,
            } => {
                self.last_segment_streamed.clear();
                if self.denied_ids.len() < MAX_TRACKED_TOOL_ITEMS {
                    self.denied_ids.insert(id.clone());
                }
                let fact = build_claude_tool_fact(
                    id.clone(),
                    name,
                    ExternalToolOutcome::Denied,
                    input.as_ref(),
                    Some(reason.to_owned()),
                    None,
                );
                observe(WorkerObservation::Tool {
                    id,
                    name: fact.tool_name.clone(),
                    state: "denied".into(),
                    summary: Some(fact.summary.clone()),
                });
                observe(WorkerObservation::ToolFact(fact));
            }
            ClaudeObservation::ToolResult {
                id,
                name,
                succeeded,
                input,
                output_preview,
                exit_code,
            } => {
                self.last_segment_streamed.clear();
                if name == "denied" || self.denied_ids.contains(&id) {
                    observe(WorkerObservation::Tool {
                        id,
                        name: format!("claude.{name}"),
                        state: "denied".into(),
                        summary: None,
                    });
                    return;
                }
                let fact = build_claude_tool_fact(
                    id.clone(),
                    name,
                    if succeeded {
                        ExternalToolOutcome::Success
                    } else {
                        ExternalToolOutcome::Failed
                    },
                    input.as_ref(),
                    output_preview,
                    exit_code,
                );
                observe(WorkerObservation::Tool {
                    id,
                    name: fact.tool_name.clone(),
                    state: if succeeded { "completed" } else { "failed" }.into(),
                    summary: Some(fact.summary.clone()),
                });
                observe(WorkerObservation::ToolFact(fact));
            }
            _ => {}
        }
    }

    fn finish(
        self,
        success: bool,
        result: Option<String>,
        observe: &mut dyn FnMut(WorkerObservation),
    ) -> WorkerCompletion {
        // A structured task reply may be sent as deltas and again
        // as the complete result. Admit exactly one consistent value.
        if self.task && !self.streamed.is_empty() {
            if result
                .as_ref()
                .is_some_and(|r| r.trim() != self.streamed.trim())
            {
                return WorkerCompletion::Failed;
            }
            observe(WorkerObservation::Text(self.streamed));
        } else if let Some(text) = result
            && let Some(suffix) = claude_completed_extra_text(
                &text,
                self.saw_streamed_text,
                self.streamed_truncated,
                &self.streamed,
                &self.last_segment_streamed,
            )
        {
            observe(WorkerObservation::Text(suffix.to_owned()));
        }
        if success {
            WorkerCompletion::Completed
        } else {
            WorkerCompletion::Failed
        }
    }
}

#[derive(Default)]
struct CodexFactCollector {
    started_items: BTreeMap<String, Value>,
    denied_ids: BTreeSet<String>,
}

impl CodexFactCollector {
    fn observe(&mut self, event: CodexObservation, observe: &mut dyn FnMut(WorkerObservation)) {
        match event {
            CodexObservation::Delta(text) => {
                observe(WorkerObservation::Text(text));
            }
            CodexObservation::ReasoningSummaryDelta { delta, .. } => {
                observe(WorkerObservation::Thinking(delta));
            }
            CodexObservation::Item { completed, item } => {
                let Some(item_type) = item["type"].as_str() else {
                    return;
                };
                if !matches!(
                    item_type,
                    "fileChange" | "commandExecution" | "mcpToolCall" | "webSearch" | "toolCall"
                ) {
                    return;
                }
                let Some(id) = item["id"].as_str() else {
                    return;
                };
                if !completed {
                    if self.started_items.len() < MAX_TRACKED_TOOL_ITEMS {
                        self.started_items.insert(id.to_owned(), item.clone());
                    }
                    let tool_name = codex_tool_name(item_type, &item);
                    let summary = codex_tool_summary(item_type, &tool_name, &item);
                    observe(WorkerObservation::Tool {
                        id: id.into(),
                        name: tool_name,
                        state: "running".into(),
                        summary: Some(summary),
                    });
                    return;
                }
                let merged = merge_json_objects(self.started_items.remove(id).as_ref(), &item);
                let raw_status = merged["status"].as_str().unwrap_or("");
                let outcome = if self.denied_ids.contains(id)
                    || matches!(raw_status, "declined" | "denied")
                {
                    if self.denied_ids.len() < MAX_TRACKED_TOOL_ITEMS {
                        self.denied_ids.insert(id.to_owned());
                    }
                    ExternalToolOutcome::Denied
                } else if matches!(raw_status, "completed" | "success")
                    || (raw_status.is_empty()
                        && extract_exit_code(&merged).is_none_or(|code| code == 0))
                {
                    ExternalToolOutcome::Success
                } else if matches!(raw_status, "failed" | "error") {
                    ExternalToolOutcome::Failed
                } else if matches!(raw_status, "cancelled" | "canceled" | "interrupted") {
                    // Distinguish interrupted commands from hard execution failures while
                    // preserving `exit_code` on the emitted `ExternalToolFact`.
                    ExternalToolOutcome::Unknown
                } else {
                    ExternalToolOutcome::Unknown
                };
                let tool_name = codex_tool_name(item_type, &merged);
                let state = match outcome {
                    ExternalToolOutcome::Success => "completed",
                    ExternalToolOutcome::Denied => "denied",
                    ExternalToolOutcome::Failed => "failed",
                    ExternalToolOutcome::Unknown => "unknown",
                };
                let fact = build_codex_tool_fact(
                    id.to_owned(),
                    item_type,
                    tool_name.clone(),
                    outcome,
                    &merged,
                );
                observe(WorkerObservation::Tool {
                    id: id.into(),
                    name: tool_name,
                    state: state.into(),
                    summary: Some(fact.summary.clone()),
                });
                observe(WorkerObservation::ToolFact(fact));
            }
            _ => {}
        }
    }
}

#[derive(Default)]
struct AcpFactCollector {
    reply: super::AcpReplyBoundary,
    tools: BTreeMap<String, Value>,
    denied_ids: BTreeSet<String>,
    synthetic_denials: u64,
}

impl AcpFactCollector {
    fn observe(&mut self, event: AcpEvent, observe: &mut dyn FnMut(WorkerObservation)) {
        match event {
            AcpEvent::Text(text) => {
                self.reply.public_text(&text);
                observe(WorkerObservation::Text(text))
            }
            AcpEvent::Thought(text) => observe(WorkerObservation::Thinking(text)),
            AcpEvent::PermissionDenied { id, denial } => {
                self.reply.denied();
                observe(WorkerObservation::PermissionDenied {
                    id: id.clone(),
                    denial: denial.clone(),
                });
                let tool_call_id = id.unwrap_or_else(|| {
                    self.synthetic_denials += 1;
                    format!("acp-denied-{}", self.synthetic_denials)
                });
                if self.denied_ids.len() < MAX_TRACKED_TOOL_ITEMS {
                    self.denied_ids.insert(tool_call_id.clone());
                }
                let buffered = self.tools.get(&tool_call_id);
                let fact = build_acp_denied_fact(tool_call_id, &denial, buffered);
                observe(WorkerObservation::Tool {
                    id: fact.tool_call_id.clone(),
                    name: fact.tool_name.clone(),
                    state: "denied".into(),
                    summary: Some(fact.summary.clone()),
                });
                observe(WorkerObservation::ToolFact(fact));
            }
            AcpEvent::Tool { id, update } => {
                let merged = merge_json_objects(self.tools.get(&id), &update);
                if self.tools.len() < MAX_TRACKED_TOOL_ITEMS || self.tools.contains_key(&id) {
                    self.tools.insert(id.clone(), merged.clone());
                }
                let status = merged["status"].as_str().unwrap_or("running");
                let status = if self.denied_ids.contains(&id) {
                    "denied"
                } else if matches!(status, "cancelled" | "canceled")
                    || (status == "failed"
                        && super::acp_tool_error(&merged).is_some_and(|error| {
                            error.eq_ignore_ascii_case("Step was canceled")
                                || error.eq_ignore_ascii_case("Step was cancelled")
                        }))
                {
                    "cancelled"
                } else {
                    status
                };
                let tool_name = acp_tool_name(&merged);
                let summary = acp_tool_summary(&tool_name, &merged);
                observe(WorkerObservation::Tool {
                    id: id.clone(),
                    name: tool_name.clone(),
                    state: status.into(),
                    summary: Some(summary),
                });
                if matches!(status, "completed" | "failed" | "cancelled")
                    && !self.denied_ids.contains(&id)
                {
                    let outcome = if status == "completed" {
                        ExternalToolOutcome::Success
                    } else {
                        ExternalToolOutcome::Failed
                    };
                    observe(WorkerObservation::ToolFact(build_acp_tool_fact(
                        id, tool_name, outcome, &merged,
                    )));
                }
            }
            _ => {}
        }
    }
}

fn merge_json_objects(base: Option<&Value>, overlay: &Value) -> Value {
    let mut out = match base {
        Some(Value::Object(map)) => map.clone(),
        _ => serde_json::Map::new(),
    };
    if let Some(map) = overlay.as_object() {
        for (key, value) in map {
            if !value.is_null() {
                out.insert(key.clone(), value.clone());
            }
        }
    }
    Value::Object(out)
}

fn codex_tool_name(item_type: &str, item: &Value) -> String {
    match item_type {
        "mcpToolCall" => {
            let tool = item["tool"]
                .as_str()
                .or_else(|| item["name"].as_str())
                .unwrap_or("tool");
            let server = item["server"].as_str().unwrap_or("");
            if server.is_empty() {
                format!("codex.mcp.{tool}")
            } else {
                format!("codex.mcp.{server}.{tool}")
            }
        }
        other => format!("codex.{other}"),
    }
}

fn claude_completed_extra_text<'a>(
    result: &'a str,
    saw_streamed_text: bool,
    streamed_truncated: bool,
    streamed: &str,
    last_segment_streamed: &str,
) -> Option<&'a str> {
    if result.is_empty() {
        return None;
    }
    if !saw_streamed_text {
        return Some(result);
    }
    if streamed_truncated {
        return None;
    }
    if let Some(suffix) = result.strip_prefix(streamed) {
        return (!suffix.is_empty()).then_some(suffix);
    }
    if !last_segment_streamed.is_empty()
        && let Some(suffix) = result.strip_prefix(last_segment_streamed)
    {
        return (!suffix.is_empty()).then_some(suffix);
    }
    if last_segment_streamed.is_empty() && streamed.trim() != result.trim() {
        return Some(result);
    }
    None
}

fn codex_tool_summary(item_type: &str, tool_name: &str, item: &Value) -> String {
    let mut touched_paths = Vec::new();
    if let Some(changes) = item.get("changes").and_then(Value::as_array) {
        for change in changes {
            if let Some(path) = change["path"]
                .as_str()
                .or_else(|| change["filePath"].as_str())
            {
                push_unique_path(&mut touched_paths, path);
            }
        }
    }
    if let Some(path) = item["path"].as_str().or_else(|| item["filePath"].as_str()) {
        push_unique_path(&mut touched_paths, path);
    }
    match item_type {
        "commandExecution" => {
            let cmd = extract_command_string(item).unwrap_or_default();
            let cwd = item["cwd"].as_str().map(str::trim).unwrap_or("");
            if !cmd.is_empty() {
                sanitize_summary(&cmd)
            } else if !cwd.is_empty() {
                sanitize_summary(&format!("commandExecution ({cwd})"))
            } else {
                tool_name.to_owned()
            }
        }
        "fileChange" => {
            if touched_paths.is_empty() {
                tool_name.to_owned()
            } else {
                let sample: Vec<&str> = touched_paths.iter().take(3).map(String::as_str).collect();
                let extra = touched_paths.len().saturating_sub(sample.len());
                let suffix = if extra > 0 {
                    format!(" (+{extra})")
                } else {
                    String::new()
                };
                sanitize_summary(&format!("fileChange {}{suffix}", sample.join(", ")))
            }
        }
        "webSearch" => {
            let query = item["query"].as_str().unwrap_or("");
            if query.is_empty() {
                tool_name.to_owned()
            } else {
                sanitize_summary(&format!("webSearch {query}"))
            }
        }
        _ => {
            if let Some(args) = item.get("arguments").filter(|v| !v.is_null()) {
                sanitize_summary(&format!("{tool_name} {}", compact_value_text(args)))
            } else {
                tool_name.to_owned()
            }
        }
    }
}

fn claude_tool_summary(name: &str, tool_name: &str, input: Option<&Value>) -> String {
    let mut touched_paths = Vec::new();
    if let Some(args) = input {
        for key in ["file_path", "path", "target_file", "notebook_path"] {
            if let Some(path) = args.get(key).and_then(Value::as_str) {
                push_unique_path(&mut touched_paths, path);
            }
        }
    }
    match name {
        "Bash" | "PowerShell" => input
            .and_then(|args| args["command"].as_str())
            .filter(|cmd| !cmd.trim().is_empty())
            .map(sanitize_summary)
            .unwrap_or_else(|| tool_name.to_owned()),
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" | "Read" | "Glob" | "Grep" | "LS" => {
            if let Some(path) = touched_paths.first() {
                sanitize_summary(&format!("{name} {path}"))
            } else if let Some(pattern) = input
                .and_then(|args| args["pattern"].as_str().or_else(|| args["glob"].as_str()))
                .filter(|p| !p.trim().is_empty())
            {
                sanitize_summary(&format!("{name} {pattern}"))
            } else {
                tool_name.to_owned()
            }
        }
        _ => input
            .filter(|args| !args.is_null())
            .map(|args| sanitize_summary(&format!("{name} {}", compact_value_text(args))))
            .unwrap_or_else(|| tool_name.to_owned()),
    }
}

fn acp_tool_summary(tool_name: &str, merged: &Value) -> String {
    let raw_cmd = super::managed_cli::acp_raw_command(merged);
    let mut touched_paths = Vec::new();
    if let Some(locations) = merged["locations"].as_array() {
        for loc in locations {
            if let Some(path) = loc["path"].as_str() {
                push_unique_path(&mut touched_paths, path);
            }
        }
    }
    if let Some(content) = merged["content"].as_array() {
        for block in content {
            if let Some(path) = block["path"].as_str() {
                push_unique_path(&mut touched_paths, path);
            }
        }
    }
    if let Some(raw_input) = merged.get("rawInput") {
        for key in [
            "path",
            "file",
            "file_path",
            "filePath",
            "target_file",
            "Path",
        ] {
            if let Some(path) = raw_input.get(key).and_then(Value::as_str) {
                push_unique_path(&mut touched_paths, path);
            }
        }
    }
    if let Some(cmd) = raw_cmd.filter(|c| !c.trim().is_empty()) {
        sanitize_summary(cmd)
    } else if !touched_paths.is_empty() {
        let title = merged["title"].as_str().unwrap_or(tool_name);
        sanitize_summary(&format!("{title} {}", touched_paths[0]))
    } else if let Some(title) = merged["title"]
        .as_str()
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        sanitize_summary(title)
    } else if let Some(raw_input) = merged.get("rawInput").filter(|v| !v.is_null()) {
        sanitize_summary(&format!("{tool_name} {}", compact_value_text(raw_input)))
    } else {
        sanitize_summary(tool_name)
    }
}

fn build_codex_tool_fact(
    tool_call_id: String,
    item_type: &str,
    tool_name: String,
    status: ExternalToolOutcome,
    item: &Value,
) -> ExternalToolFact {
    let capability_id = match item_type {
        "commandExecution" => "local.shell.exec",
        "fileChange" => "local.file.edit",
        "mcpToolCall" => "mcp.tool",
        "webSearch" => "local.web.search",
        _ => "external.tool",
    }
    .to_owned();
    let mut touched_paths = Vec::new();
    if let Some(changes) = item.get("changes").and_then(Value::as_array) {
        for change in changes {
            if let Some(path) = change["path"]
                .as_str()
                .or_else(|| change["filePath"].as_str())
            {
                push_unique_path(&mut touched_paths, path);
            }
        }
    }
    if let Some(path) = item["path"].as_str().or_else(|| item["filePath"].as_str()) {
        push_unique_path(&mut touched_paths, path);
    }
    let summary = match item_type {
        "commandExecution" => {
            let cmd = extract_command_string(item).unwrap_or_default();
            let cwd = item["cwd"].as_str().map(str::trim).unwrap_or("");
            if !cmd.is_empty() {
                sanitize_summary(&cmd)
            } else if !cwd.is_empty() {
                sanitize_summary(&format!("commandExecution ({cwd})"))
            } else {
                tool_name.clone()
            }
        }
        "fileChange" => {
            if touched_paths.is_empty() {
                tool_name.clone()
            } else {
                let sample: Vec<&str> = touched_paths.iter().take(3).map(String::as_str).collect();
                let extra = touched_paths.len().saturating_sub(sample.len());
                let suffix = if extra > 0 {
                    format!(" (+{extra})")
                } else {
                    String::new()
                };
                sanitize_summary(&format!("fileChange {}{suffix}", sample.join(", ")))
            }
        }
        "webSearch" => {
            let query = item["query"].as_str().unwrap_or("");
            if query.is_empty() {
                tool_name.clone()
            } else {
                sanitize_summary(&format!("webSearch {query}"))
            }
        }
        _ => {
            if let Some(args) = item.get("arguments").filter(|v| !v.is_null()) {
                sanitize_summary(&format!("{tool_name} {}", compact_value_text(args)))
            } else {
                tool_name.clone()
            }
        }
    };
    let exit_code = extract_exit_code(item);
    let output_preview = extract_codex_output_preview(item);
    ExternalToolFact {
        tool_call_id,
        tool_name,
        capability_id,
        status,
        summary,
        exit_code,
        output_preview,
        touched_paths,
    }
}

fn build_claude_tool_fact(
    tool_call_id: String,
    name: &'static str,
    status: ExternalToolOutcome,
    input: Option<&Value>,
    output_preview: Option<String>,
    exit_code: Option<i32>,
) -> ExternalToolFact {
    let tool_name = format!("claude.{name}");
    let capability_id = match name {
        "Bash" | "PowerShell" => "local.shell.exec",
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => "local.file.edit",
        "Read" | "Glob" | "Grep" | "LS" => "local.file.read",
        "WebFetch" | "WebSearch" => "local.web.fetch",
        _ => "external.tool",
    }
    .to_owned();
    let mut touched_paths = Vec::new();
    if let Some(args) = input {
        for key in ["file_path", "path", "target_file", "notebook_path"] {
            if let Some(path) = args.get(key).and_then(Value::as_str) {
                push_unique_path(&mut touched_paths, path);
            }
        }
    }
    let summary = match name {
        "Bash" | "PowerShell" => input
            .and_then(|args| args["command"].as_str())
            .filter(|cmd| !cmd.trim().is_empty())
            .map(sanitize_summary)
            .unwrap_or_else(|| tool_name.clone()),
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" | "Read" | "Glob" | "Grep" | "LS" => {
            if let Some(path) = touched_paths.first() {
                sanitize_summary(&format!("{name} {path}"))
            } else if let Some(pattern) = input
                .and_then(|args| args["pattern"].as_str().or_else(|| args["glob"].as_str()))
                .filter(|p| !p.trim().is_empty())
            {
                sanitize_summary(&format!("{name} {pattern}"))
            } else {
                tool_name.clone()
            }
        }
        _ => input
            .filter(|args| !args.is_null())
            .map(|args| sanitize_summary(&format!("{name} {}", compact_value_text(args))))
            .unwrap_or_else(|| tool_name.clone()),
    };
    let preview = output_preview
        .as_deref()
        .map(sanitize_preview)
        .filter(|text| !text.is_empty());
    ExternalToolFact {
        tool_call_id,
        tool_name,
        capability_id,
        status,
        summary,
        exit_code,
        output_preview: preview,
        touched_paths,
    }
}

fn build_acp_tool_fact(
    tool_call_id: String,
    tool_name: String,
    status: ExternalToolOutcome,
    merged: &Value,
) -> ExternalToolFact {
    let kind = merged["kind"].as_str().unwrap_or("");
    let raw_cmd = super::managed_cli::acp_raw_command(merged);
    let capability_id = match kind {
        "execute" => "local.shell.exec",
        "edit" | "delete" | "move" => "local.file.edit",
        "read" | "search" => "local.file.read",
        "mcp" => "mcp.tool",
        "fetch" => "local.web.fetch",
        _ if raw_cmd.is_some() => "local.shell.exec",
        _ => {
            let lower = tool_name.to_ascii_lowercase();
            if lower.contains("bash")
                || lower.contains("shell")
                || lower.contains("command")
                || lower.contains("exec")
            {
                "local.shell.exec"
            } else if lower.contains("write")
                || lower.contains("edit")
                || lower.contains("patch")
                || lower.contains("delete")
            {
                "local.file.edit"
            } else if lower.contains("read")
                || lower.contains("grep")
                || lower.contains("glob")
                || lower.contains("list")
            {
                "local.file.read"
            } else {
                "external.tool"
            }
        }
    }
    .to_owned();
    let mut touched_paths = Vec::new();
    if let Some(locations) = merged["locations"].as_array() {
        for loc in locations {
            if let Some(path) = loc["path"].as_str() {
                push_unique_path(&mut touched_paths, path);
            }
        }
    }
    if let Some(content) = merged["content"].as_array() {
        for block in content {
            if let Some(path) = block["path"].as_str() {
                push_unique_path(&mut touched_paths, path);
            }
        }
    }
    if let Some(raw_input) = merged.get("rawInput") {
        for key in [
            "path",
            "file",
            "file_path",
            "filePath",
            "target_file",
            "Path",
        ] {
            if let Some(path) = raw_input.get(key).and_then(Value::as_str) {
                push_unique_path(&mut touched_paths, path);
            }
        }
    }
    let summary = if let Some(cmd) = raw_cmd.filter(|c| !c.trim().is_empty()) {
        sanitize_summary(cmd)
    } else if !touched_paths.is_empty() {
        let title = merged["title"].as_str().unwrap_or(&tool_name);
        sanitize_summary(&format!("{title} {}", touched_paths[0]))
    } else if let Some(title) = merged["title"]
        .as_str()
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        sanitize_summary(title)
    } else if let Some(raw_input) = merged.get("rawInput").filter(|v| !v.is_null()) {
        sanitize_summary(&format!("{tool_name} {}", compact_value_text(raw_input)))
    } else {
        sanitize_summary(&tool_name)
    };
    let exit_code = extract_exit_code(&merged["rawOutput"]).or_else(|| extract_exit_code(merged));
    let output_preview = extract_acp_output_preview(merged);
    ExternalToolFact {
        tool_call_id,
        tool_name,
        capability_id,
        status,
        summary,
        exit_code,
        output_preview,
        touched_paths,
    }
}

fn build_acp_denied_fact(
    tool_call_id: String,
    denial: &super::AcpPermissionDenial,
    buffered: Option<&Value>,
) -> ExternalToolFact {
    let capability_id = match denial.denied_tool {
        "command" => "local.shell.exec",
        "file_edit" | "file_delete" | "file_move" => "local.file.edit",
        "file_read" | "search" => "local.file.read",
        "mcp" => "mcp.tool",
        "fetch" => "local.web.fetch",
        _ => "external.tool",
    }
    .to_owned();
    let tool_name = denial
        .denied_tool_name
        .as_deref()
        .map(|name| format!("acp.{name}"))
        .or_else(|| buffered.map(acp_tool_name))
        .unwrap_or_else(|| format!("acp.{}", denial.denied_tool));
    let mut touched_paths = Vec::new();
    if let Some(target) = denial.denied_target_summary.as_deref() {
        push_unique_path(&mut touched_paths, target);
    }
    let summary = buffered
        .and_then(super::managed_cli::acp_raw_command)
        .filter(|cmd| !cmd.trim().is_empty())
        .map(sanitize_summary)
        .or_else(|| {
            denial
                .denied_target_summary
                .as_deref()
                .map(|target| sanitize_summary(&format!("{} {target}", denial.denied_tool)))
        })
        .unwrap_or_else(|| {
            sanitize_summary(&format!("{tool_name} ({})", denial.denial_reason_code))
        });
    ExternalToolFact {
        tool_call_id,
        tool_name,
        capability_id,
        status: ExternalToolOutcome::Denied,
        summary,
        exit_code: None,
        output_preview: Some(sanitize_preview(denial.denial_reason_code)),
        touched_paths,
    }
}

fn extract_command_string(item: &Value) -> Option<String> {
    if let Some(cmd) = item["command"].as_str().filter(|s| !s.trim().is_empty()) {
        return Some(cmd.to_owned());
    }
    for key in ["command", "argv", "args"] {
        if let Some(parts) = item.get(key).and_then(Value::as_array) {
            let joined: Vec<&str> = parts.iter().filter_map(Value::as_str).collect();
            if !joined.is_empty() {
                return Some(joined.join(" "));
            }
        }
    }
    None
}

fn extract_exit_code(value: &Value) -> Option<i32> {
    value
        .get("exitCode")
        .or_else(|| value.get("exit_code"))
        .or_else(|| value.get("returnCode"))
        .or_else(|| value.get("returncode"))
        .and_then(Value::as_i64)
        .and_then(|code| i32::try_from(code).ok())
}

fn extract_codex_output_preview(item: &Value) -> Option<String> {
    let mut parts = Vec::new();
    for key in [
        "aggregatedOutput",
        "output",
        "stdout",
        "stderr",
        "result",
        "error",
    ] {
        if let Some(val) = item.get(key).filter(|v| !v.is_null()) {
            let text = compact_value_text(val);
            if !text.is_empty() {
                parts.push(text);
                if key == "aggregatedOutput" || key == "output" {
                    break;
                }
            }
        }
    }
    if parts.is_empty() {
        return None;
    }
    let preview = sanitize_preview(&parts.join("\n"));
    (!preview.is_empty()).then_some(preview)
}

fn extract_acp_output_preview(merged: &Value) -> Option<String> {
    if let Some(raw) = merged.get("rawOutput").filter(|v| !v.is_null()) {
        let mut parts = Vec::new();
        if let Some(s) = raw.as_str() {
            parts.push(s.to_owned());
        } else if let Some(obj) = raw.as_object() {
            for key in ["stdout", "output", "text", "stderr", "error", "message"] {
                if let Some(val) = obj.get(key).filter(|v| !v.is_null()) {
                    let text = compact_value_text(val);
                    if !text.is_empty() {
                        parts.push(text);
                    }
                }
            }
            if parts.is_empty() {
                parts.push(compact_value_text(raw));
            }
        } else {
            parts.push(compact_value_text(raw));
        }
        let preview = sanitize_preview(&parts.join("\n"));
        if !preview.is_empty() {
            return Some(preview);
        }
    }
    if let Some(content) = merged.get("content").and_then(Value::as_array) {
        let mut parts = Vec::new();
        for block in content {
            if let Some(text) = block["content"]["text"]
                .as_str()
                .or_else(|| block["text"].as_str())
                .filter(|s| !s.trim().is_empty())
            {
                parts.push(text.to_owned());
            }
        }
        if !parts.is_empty() {
            let preview = sanitize_preview(&parts.join("\n"));
            if !preview.is_empty() {
                return Some(preview);
            }
        }
    }
    super::acp_tool_error(merged)
        .as_deref()
        .map(sanitize_preview)
        .filter(|text| !text.is_empty())
}

fn compact_value_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn push_unique_path(paths: &mut Vec<String>, raw: &str) {
    if paths.len() >= MAX_FACT_TOUCHED_PATHS {
        return;
    }
    let clean = sanitize_summary(raw);
    if !clean.is_empty() && !paths.iter().any(|existing| existing == &clean) {
        paths.push(clean);
    }
}

fn sanitize_summary(raw: &str) -> String {
    let redacted = peer_store::memory_markdown::redact_credential_text(raw);
    let collapsed: String = redacted
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    head_tail_clip(&collapsed, MAX_FACT_SUMMARY_BYTES)
}

fn sanitize_preview(raw: &str) -> String {
    let redacted = peer_store::memory_markdown::redact_credential_text(raw);
    let cleaned: String = redacted
        .chars()
        .map(|ch| {
            if ch == '\n' {
                '\n'
            } else if ch.is_control() {
                ' '
            } else {
                ch
            }
        })
        .collect();
    head_tail_clip(cleaned.trim(), MAX_FACT_PREVIEW_BYTES)
}

fn head_tail_clip(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    const SEP: &str = " … ";
    if max_bytes <= SEP.len() + 8 {
        let mut end = max_bytes.min(text.len());
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        return text[..end].to_owned();
    }
    let budget = max_bytes - SEP.len();
    let head_budget = (budget * 3) / 5;
    let tail_budget = budget - head_budget;
    let mut head_end = head_budget.min(text.len());
    while head_end > 0 && !text.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let mut tail_start = text.len().saturating_sub(tail_budget);
    while tail_start < text.len() && !text.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    if tail_start <= head_end {
        return text.to_owned();
    }
    format!("{}{SEP}{}", &text[..head_end], &text[tail_start..])
}

pub(crate) fn codex_lease_reusable(result: &Result<WorkerCompletion, &'static str>) -> bool {
    matches!(result, Ok(WorkerCompletion::Completed))
}

pub(crate) fn apply_claude_binding(identity: &mut RuntimeFrozenIdentity, binding: &RuntimeBinding) {
    if let Some(model) = binding
        .model
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        identity.model = Some(model.to_owned());
    }
    if let Some(effort) = binding
        .effort
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        identity.effort = Some(effort.to_owned());
    }
}

#[cfg(test)]
mod resume_tests {
    use super::{
        WorkerBridge, WorkerCompletion, apply_claude_binding, codex_lease_reusable,
        codex_open_resume,
    };
    use peer_protocol::{
        LocalAccessLevel,
        runtime_harness::{RuntimeBinding, RuntimeFrozenIdentity, RuntimeKind},
    };

    #[test]
    fn external_session_resumes_until_it_is_dead_or_unknown() {
        assert_eq!(
            codex_open_resume(Some("thread-1"), false, false)
                .unwrap()
                .as_deref(),
            Some("thread-1")
        );
        assert_eq!(
            codex_open_resume(Some("thread-1"), false, true).unwrap(),
            None
        );
        assert_eq!(
            codex_open_resume(Some("thread-1"), true, false),
            Err("unknown_outcome")
        );
    }

    #[test]
    fn codex_lease_is_reusable_only_after_clean_completion() {
        assert!(codex_lease_reusable(&Ok(WorkerCompletion::Completed)));
        assert!(!codex_lease_reusable(&Ok(WorkerCompletion::Failed)));
        assert!(!codex_lease_reusable(&Ok(WorkerCompletion::Cancelled)));
        assert!(!codex_lease_reusable(&Err("runtime_disconnected")));
    }

    #[test]
    fn claude_completed_text_deduplicates_multiturn_and_oversize_streams() {
        use super::claude_completed_extra_text;
        assert_eq!(
            claude_completed_extra_text("完整结果", false, false, "", ""),
            Some("完整结果")
        );
        assert_eq!(
            claude_completed_extra_text("第一步第二步", true, false, "第一步第二步", "第二步"),
            None
        );
        assert_eq!(
            claude_completed_extra_text("第二步", true, false, "第一步第二步", "第二步"),
            None
        );
        assert_eq!(
            claude_completed_extra_text("第一步补尾", true, false, "第一步", "第一步"),
            Some("补尾")
        );
        assert_eq!(
            claude_completed_extra_text("工具后的新回复", true, false, "工具前文本", ""),
            Some("工具后的新回复")
        );
        assert_eq!(
            claude_completed_extra_text("超长正文", true, true, "前64KB", "后段"),
            None
        );
    }

    #[test]
    fn claude_worker_binding_propagates_model_and_effort() {
        let mut identity = RuntimeFrozenIdentity {
            control_fingerprint: None,
            fast_mode: None,
            run_runtime_kind: RuntimeKind::ClaudeCode,
            runtime_instance_id: "local:claude_code".into(),
            manifest_id: None,
            instance_config_fingerprint: None,
            model_provider_id: None,
            model: None,
            effort: None,
            profile_revision: None,
            account_scope: None,
            account_usage_revision: None,
            worktree_id: None,
            run_id: "run-1".into(),
            turn_id: "turn-1".into(),
            attempt_id: "att-1".into(),
        };
        let binding = RuntimeBinding {
            kind: RuntimeKind::ClaudeCode,
            model: Some("claude-sonnet-4-5".into()),
            effort: Some("high".into()),
            ..RuntimeBinding::default()
        };
        apply_claude_binding(&mut identity, &binding);
        assert_eq!(identity.model.as_deref(), Some("claude-sonnet-4-5"));
        assert_eq!(identity.effort.as_deref(), Some("high"));

        let bridge =
            WorkerBridge::with_access(RuntimeKind::Codex, LocalAccessLevel::FullLocal).unwrap();
        let (caps, _) = bridge.projection();
        assert!(caps.iter().any(|cap| cap == "local.shell.exec"));
        assert!(caps.iter().any(|cap| cap == "local.file.edit"));
    }
}

fn acp_terminal(
    reason: &str,
    permission_denied: bool,
    cancel_requested: bool,
) -> (&'static str, WorkerCompletion) {
    let failure = match reason {
        "end_turn" | "cancelled" if cancel_requested => {
            return ("cancelled", WorkerCompletion::Cancelled);
        }
        "end_turn" | "cancelled" if permission_denied => "permission_denied",
        "end_turn" => return ("end_turn", WorkerCompletion::Completed),
        "cancelled" => {
            return (
                "engine_interrupted",
                WorkerCompletion::Interrupted("engine_interrupted"),
            );
        }
        "max_tokens" => "max_tokens",
        "max_turn_requests" => "max_turn_requests",
        "refusal" => "refusal",
        _ => "unknown",
    };
    (failure, WorkerCompletion::Failed)
}
#[test]
fn acp_worker_needs_public_text_after_the_last_denial() {
    let denial = |id: &str| AcpEvent::PermissionDenied {
        id: Some(id.to_owned()),
        denial: super::AcpPermissionDenial {
            denial_reason_code: "runtime_policy_denied",
            denied_tool: "command",
            denied_tool_name: Some("call_mcp_tool".into()),
            denied_target_category: None,
            denied_target_summary: None,
            command_block: None,
        },
    };
    let mut collector = AcpFactCollector::default();
    let mut facts = 0;
    let mut observe = |event| {
        if matches!(event, WorkerObservation::ToolFact(_)) {
            facts += 1;
        }
    };
    for event in [
        AcpEvent::Text("checking the local file".into()),
        denial("first"),
        AcpEvent::Thought("will report".into()),
        AcpEvent::Text("   ".into()),
        AcpEvent::Tool {
            id: "first".into(),
            update: serde_json::json!({"status":"failed"}),
        },
    ] {
        collector.observe(event, &mut observe);
    }
    let terminal =
        |c: &AcpFactCollector| acp_terminal("end_turn", c.reply.awaiting_reply(), false).1;
    assert!(matches!(terminal(&collector), WorkerCompletion::Failed));
    collector.observe(
        AcpEvent::Text("the operation was denied".into()),
        &mut observe,
    );
    assert!(matches!(terminal(&collector), WorkerCompletion::Completed));
    collector.observe(denial("second"), &mut observe);
    assert!(matches!(terminal(&collector), WorkerCompletion::Failed));
    assert_eq!(facts, 2);
}

#[test]
fn only_end_turn_can_publish() {
    assert!(matches!(
        acp_terminal("end_turn", true, false),
        ("permission_denied", WorkerCompletion::Failed)
    ));
    assert!(matches!(
        acp_terminal("cancelled", true, true).1,
        WorkerCompletion::Cancelled
    ));
    for reason in [
        "max_tokens",
        "max_turn_requests",
        "cancelled",
        "refusal",
        "unknown",
        "",
        "completed",
    ] {
        assert!(!matches!(
            acp_terminal(reason, false, false).1,
            WorkerCompletion::Completed
        ));
    }
    assert!(matches!(
        acp_terminal("end_turn", false, false).1,
        WorkerCompletion::Completed
    ));
    assert!(matches!(
        acp_terminal("cancelled", true, false),
        ("permission_denied", WorkerCompletion::Failed)
    ));
    assert!(matches!(
        acp_terminal("cancelled", false, true),
        ("cancelled", WorkerCompletion::Cancelled)
    ));
    assert!(matches!(
        acp_terminal("cancelled", false, false),
        (
            "engine_interrupted",
            WorkerCompletion::Interrupted("engine_interrupted")
        )
    ));
}

#[test]
fn r42_revoked_authority_never_disguises_as_cancelled_or_interrupted() {
    assert_eq!(
        revoked_authority_result("policy_revoked", Ok(WorkerCompletion::Completed)),
        Err("policy_revoked")
    );
    assert_eq!(
        revoked_authority_result("runtime_authority_changed", Ok(WorkerCompletion::Cancelled)),
        Err("runtime_authority_changed")
    );
    assert_eq!(
        revoked_authority_result(
            "host_lease_takeover",
            Ok(WorkerCompletion::Interrupted("engine_interrupted"))
        ),
        Err("host_lease_takeover")
    );
    assert_eq!(
        revoked_authority_result("policy_revoked", Err("runtime_disconnected")),
        Err("runtime_disconnected")
    );
}

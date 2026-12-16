//! One admitted attempt on a managed checkout. Bridge providers own their
//! respective calls and return an observation only after the host settles it.
use super::*;
use crate::{
    CancellationToken, conversation_host::DirectTurnToolExecutor, manifest::FrozenRuntimeInstance,
    providers::CapabilityProvider,
};
use peer_protocol::runtime_harness::{RuntimeBinding, RuntimeFrozenIdentity, RuntimeKind};
use std::path::Path;

pub struct WorkerTransport<'a> {
    pub home: &'a Path,
    pub cwd: &'a Path,
    pub instance: &'a FrozenRuntimeInstance,
    pub binding: &'a RuntimeBinding,
    pub permissions: RuntimePermissionTranslator,
    pub resume: Option<String>,
    pub unknown_outcome: bool,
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

pub enum WorkerObservation {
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
    },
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
        match kind {
            RuntimeKind::Codex => Ok(Self::Codex(CodexApprovalBridge::for_worker(Some(level)))),
            RuntimeKind::ClaudeCode => Ok(Self::Claude(ClaudeApprovalBridge::default())),
            RuntimeKind::Acp => Ok(Self::Acp(AcpApprovalBridge::worker())),
            RuntimeKind::Peer => Err("runtime_instance_manifest_mismatch"),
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
    pub freeze: &'a mut FreezeWorker<'a>,
    pub observe: &'a mut (dyn FnMut(WorkerObservation) + Send),
}

pub enum WorkerCompletion {
    Completed,
    Failed,
    Cancelled,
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
        if episode.transcript.is_task() != episode.tools.is_none()
            || (episode.tools.is_none()
                && (self.resume.is_some()
                    || self.permissions != RuntimePermissionTranslator::ReadOnly
                    || super::launch_resources::control_endpoint().is_some()))
        {
            return Err("runtime_authority_changed");
        }
        let (authority, cancel) = (episode.authority, episode.cancel);
        let mut pending = Box::pin(async {
            let mut clock = tokio::time::interval(std::time::Duration::from_millis(100));
            loop {
                clock.tick().await;
                if !authority() {
                    cancel.cancel();
                    break;
                }
            }
        });
        let run = async {
            match bridge {
                WorkerBridge::Codex(bridge) => Box::pin(self.codex(bridge, episode)).await,
                WorkerBridge::Claude(bridge) => Box::pin(self.claude(bridge, episode)).await,
                WorkerBridge::Acp(bridge) => Box::pin(self.acp(bridge, episode)).await,
            }
        };
        tokio::pin!(run);
        tokio::select! {
            result = &mut run => result,
            _ = &mut pending => run.await,
        }
    }

    async fn codex(
        &self,
        bridge: &CodexApprovalBridge,
        mut episode: WorkerEpisode<'_, '_>,
    ) -> Result<WorkerCompletion, &'static str> {
        let mut lease = tokio::select! {
            _ = episode.cancel.cancelled() => return Ok(WorkerCompletion::Cancelled),
            result = CodexLease::acquire(self.home, self.cwd, self.instance, self.binding,
                self.permissions.peer_native()) => result.map_err(|error| error.code)?,
        };
        let driver = lease.driver();
        let run = async {
            let resume = codex_open_resume(self.resume.as_deref(), self.unknown_outcome, false)?;
            let opened = match driver
                .drive(CodexOperation::Open {
                    model: self.binding.model.clone(),
                    resume: resume.clone(),
                })
                .await
            {
                Err(_) if resume.is_some() => {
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
            (episode.freeze)(&episode.identity, &id)?;
            if episode.cancel.is_cancelled() {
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
                            "interrupted" => WorkerCompletion::Cancelled,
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
                        if let Some(event) = bridge
                            .review(driver, episode.tools.as_deref_mut().ok_or("task_turn_tools_denied")?, ticket, item, episode.cancel)
                            .await?
                        {
                            Self::observe_codex_tool(event, episode.observe);
                        }
                    }
                    event => Self::observe_codex_tool(event, episode.observe),
                }
            }
        }
        .await;
        revoke_managed_launch();
        let reusable = episode.tools.is_some() && codex_lease_reusable(&run);
        lease.finish(reusable).await?;
        run
    }

    fn observe_codex_tool(event: CodexObservation, observe: &mut dyn FnMut(WorkerObservation)) {
        if let CodexObservation::Item { completed, item } = event
            && let Some(name @ ("fileChange" | "commandExecution")) = item["type"].as_str()
            && let Some(id) = item["id"].as_str()
        {
            observe(WorkerObservation::Tool {
                id: id.into(),
                name: format!("codex.{name}"),
                state: if completed { "completed" } else { "running" }.into(),
            });
        }
    }

    async fn claude(
        &self,
        bridge: &ClaudeApprovalBridge,
        mut episode: WorkerEpisode<'_, '_>,
    ) -> Result<WorkerCompletion, &'static str> {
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
                ClaudeStreamJsonDriver::connect_worker(
                    launch,
                    self.instance,
                    self.cwd,
                    self.home,
                    self.permissions,
                    resume,
                )
                .await
            } => result?,
        };
        apply_claude_binding(&mut episode.identity, self.binding);
        let task = episode.transcript.is_task();
        let mut streamed = String::new();
        let mut observe = |event| match event {
            ClaudeObservation::Text(text) => (episode.observe)(WorkerObservation::Text(text)),
            ClaudeObservation::Thinking { text, .. } => {
                (episode.observe)(WorkerObservation::Thinking(text))
            }
            ClaudeObservation::ToolProposed { id, name } => {
                (episode.observe)(WorkerObservation::Tool {
                    id,
                    name: name.into(),
                    state: "running".into(),
                })
            }
            ClaudeObservation::ToolResult {
                id,
                name,
                succeeded,
            } => (episode.observe)(WorkerObservation::Tool {
                id,
                name: name.into(),
                state: if succeeded { "completed" } else { "failed" }.into(),
            }),
            _ => {}
        };
        let run = async {
            (episode.freeze)(&episode.identity, driver.session_id())?;
            if episode.cancel.is_cancelled() {
                return Ok(WorkerCompletion::Cancelled);
            }
            driver
                .start(episode.identity, episode.transcript, episode.prompt, &[])
                .await?;
            loop {
                match drive_episode(episode.tools.as_deref_mut(), driver.next(episode.cancel))
                    .await?
                {
                    ClaudeObservation::Completed { success, result } => {
                        // A structured task reply may be sent as deltas and again
                        // as the complete result. Admit exactly one consistent value.
                        if task && !streamed.is_empty() {
                            if result.as_ref().is_some_and(|r| r.trim() != streamed.trim()) {
                                return Ok(WorkerCompletion::Failed);
                            }
                            observe(ClaudeObservation::Text(streamed));
                        } else if let Some(text) = result {
                            // Worker/verifier observers already received partial text.
                            // A repeated final JSON document would be ambiguous.
                            let suffix = text.strip_prefix(&streamed).unwrap_or(&text);
                            if !suffix.is_empty() {
                                observe(ClaudeObservation::Text(suffix.to_owned()));
                            }
                        }
                        return Ok(if success {
                            WorkerCompletion::Completed
                        } else {
                            WorkerCompletion::Failed
                        });
                    }
                    ClaudeObservation::Text(text) if task => {
                        if streamed.len().saturating_add(text.len()) > 65536 {
                            return Err("task_turn_reply_too_large");
                        }
                        streamed.push_str(&text);
                    }
                    ClaudeObservation::Text(text) => {
                        if streamed.len().saturating_add(text.len()) <= 65536 {
                            streamed.push_str(&text);
                        }
                        observe(ClaudeObservation::Text(text));
                    }
                    ClaudeObservation::Approval(request) => {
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
                    }
                    observation => observe(observation),
                }
            }
        }
        .await;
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
            result = AcpLease::acquire(self.home, self.cwd, self.instance, self.binding) => result?,
        };
        let driver = lease.driver();
        let run = async {
            if self.unknown_outcome {
                return Err("unknown_outcome");
            }
            let prompt = if driver.has_managed_control() {
                episode.prompt
            } else {
                episode
                    .prompt_without_control
                    .unwrap_or(Ok(episode.prompt))?
            };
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
            (episode.freeze)(
                &episode.identity,
                driver.session_id().ok_or("runtime_invalid_frame")?,
            )?;
            if episode.cancel.is_cancelled() {
                return Ok(WorkerCompletion::Cancelled);
            }
            driver
                .start(episode.identity, episode.transcript, prompt, &[])
                .await?;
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
                        let (reason, completion) = acp_terminal(&reason);
                        (episode.observe)(WorkerObservation::ProtocolTerminal(reason));
                        return Ok(completion);
                    }
                    AcpEvent::Permission(request) => {
                        for event in bridge
                            .review(
                                driver,
                                episode
                                    .tools
                                    .as_deref_mut()
                                    .ok_or("task_turn_tools_denied")?,
                                request,
                                self.permissions.generic_acp(),
                                episode.cancel,
                            )
                            .await?
                        {
                            Self::observe_acp(event, episode.observe);
                        }
                    }
                    event => Self::observe_acp(event, episode.observe),
                }
            }
        }
        .await;
        revoke_managed_launch();
        let reusable = episode.tools.is_some() && codex_lease_reusable(&run);
        lease.finish(reusable).await?;
        run
    }

    fn observe_acp(event: AcpEvent, observe: &mut dyn FnMut(WorkerObservation)) {
        match event {
            AcpEvent::Text(text) => observe(WorkerObservation::Text(text)),
            AcpEvent::Thought(text) => observe(WorkerObservation::Thinking(text)),
            AcpEvent::PermissionDenied { id, denial } => {
                observe(WorkerObservation::PermissionDenied { id, denial });
            }
            AcpEvent::Tool { id, update } => {
                let status = update["status"].as_str().unwrap_or("running");
                let status = if matches!(status, "cancelled" | "canceled")
                    || (status == "failed"
                        && super::acp_tool_error(&update).is_some_and(|error| {
                            error.eq_ignore_ascii_case("Step was canceled")
                                || error.eq_ignore_ascii_case("Step was cancelled")
                        })) {
                    "cancelled"
                } else {
                    status
                };
                observe(WorkerObservation::Tool {
                    id,
                    name: acp_tool_name(&update),
                    state: status.into(),
                });
            }
            _ => {}
        }
    }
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
    fn claude_worker_binding_propagates_model_and_effort() {
        let mut identity = RuntimeFrozenIdentity {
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

fn acp_terminal(reason: &str) -> (&'static str, WorkerCompletion) {
    let failure = match reason {
        "end_turn" => return ("end_turn", WorkerCompletion::Completed),
        "cancelled" => return ("cancelled", WorkerCompletion::Cancelled),
        "max_tokens" => "max_tokens",
        "max_turn_requests" => "max_turn_requests",
        "refusal" => "refusal",
        _ => "unknown",
    };
    (failure, WorkerCompletion::Failed)
}
#[test]
fn only_end_turn_can_publish() {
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
            acp_terminal(reason).1,
            WorkerCompletion::Completed
        ));
    }
    assert!(matches!(
        acp_terminal("end_turn").1,
        WorkerCompletion::Completed
    ));
}

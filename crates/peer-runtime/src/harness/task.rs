//! A single, isolated protocol episode. It has neither a control mount nor
//! a tool executor. Transcript facts go to the original leased operation.
use super::{worker::*, *};
use crate::{CancellationToken, manifest::RuntimeInstanceStore};
use peer_protocol::runtime_harness::{RuntimeBinding, RuntimeFrozenIdentity};
use peer_store::matter::v10::TransportClaim;
use std::path::Path;

pub struct TaskRequest<'a> {
    pub home: &'a Path,
    pub logical: &'a str,
    pub claim: TransportClaim,
    pub binding: &'a RuntimeBinding,
    pub model_selection: Option<&'a serde_json::Value>,
    pub prompt: &'a str,
    pub authority: &'a (dyn Fn() -> bool + Send + Sync),
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Candidate {
    reply: String,
}
#[derive(Debug, PartialEq)]
pub enum TaskFailure {
    Unavailable,
    Failed,
    Unknown,
}
impl TaskRequest<'_> {
    pub async fn execute(self, cancel: &CancellationToken) -> Result<String, TaskFailure> {
        use TaskFailure::*;
        let (binding, instance) = RuntimeInstanceStore::new(self.home)
            .freeze_worker(None, Some(self.binding))
            .map_err(|_| Unavailable)?;
        let turn = match &self.claim {
            TransportClaim::Gate(t) => t.attempt.clone(),
            TransportClaim::Mail(t) => t.attempt.clone(),
            TransportClaim::Input(t) => t.turn.clone(),
        };
        let run = self.claim.run().to_owned();
        let attempt = self.claim.attempt().to_owned();
        let workspace = self.claim.workspace().to_owned();
        let matter = self.claim.matter().map(str::to_owned);
        let request = IsolatedRequest {
            home: self.home,
            logical: self.logical,
            workspace: &workspace,
            binding: &binding,
            model_selection: self.model_selection,
            prompt: self.prompt,
            authority: self.authority,
        };
        let response = request
            .drive(
                &instance,
                EpisodeScope {
                    run,
                    attempt,
                    turn,
                    matter,
                    transcript: HarnessTranscript::task(self.home, self.logical, self.claim),
                },
                cancel,
            )
            .await?;
        let candidate: Candidate = serde_json::from_str(&response).map_err(|_| Failed)?;
        checked_reply(candidate.reply)
    }
}

fn checked_reply(reply: String) -> Result<String, TaskFailure> {
    if reply.trim().is_empty() || reply.len() > 16384 {
        return Err(TaskFailure::Failed);
    }
    Ok(reply)
}
struct EpisodeScope {
    run: String,
    attempt: String,
    turn: String,
    matter: Option<String>,
    transcript: HarnessTranscript,
}
pub struct IsolatedRequest<'a> {
    pub home: &'a Path,
    pub logical: &'a str,
    pub workspace: &'a str,
    pub binding: &'a RuntimeBinding,
    pub model_selection: Option<&'a serde_json::Value>,
    pub prompt: &'a str,
    pub authority: &'a (dyn Fn() -> bool + Send + Sync),
}
impl IsolatedRequest<'_> {
    /// Read-only tools can still read the project. Only an adapter that
    /// can remove native tools as well may handle a history-only request.
    pub fn supports_handoff_summary(kind: peer_protocol::runtime_harness::RuntimeKind) -> bool {
        matches!(
            kind,
            peer_protocol::runtime_harness::RuntimeKind::ClaudeCode
        )
    }

    pub async fn group_speaker(
        self,
        instance: &crate::manifest::FrozenRuntimeInstance,
        cancel: &CancellationToken,
    ) -> Result<String, TaskFailure> {
        let transcript = HarnessTranscript::group_speaker(self.home, self.logical, self.workspace)
            .map_err(|_| TaskFailure::Unavailable)?;
        let id = format!("speaker-{}", self.logical);
        let scope = EpisodeScope {
            run: id.clone(),
            attempt: id.clone(),
            turn: id,
            matter: None,
            transcript,
        };
        checked_reply(self.drive(instance, scope, cancel).await?)
    }
    /// A separate, tool-free episode, never a resume. Authority and
    /// dispatch/terminal receipts belong to the original foreground attempt.
    pub async fn handoff_summary(
        self,
        instance: &crate::manifest::FrozenRuntimeInstance,
        turn: &str,
        receipt: impl Fn(&serde_json::Value) -> Result<bool, &'static str> + Send + Sync + 'static,
        cancel: &CancellationToken,
    ) -> Result<String, TaskFailure> {
        if !Self::supports_handoff_summary(instance.kind())
            || self.binding.kind != instance.kind()
            || self
                .binding
                .model
                .as_deref()
                .is_none_or(|m| m.trim().is_empty() || m.trim() != m)
        {
            return Err(TaskFailure::Unavailable);
        }
        let transcript =
            HarnessTranscript::handoff_summary(self.home, self.logical, self.workspace, receipt);
        let id = format!("handoff-{turn}");
        let scope = EpisodeScope {
            run: id.clone(),
            attempt: id.clone(),
            turn: id,
            matter: None,
            transcript,
        };
        // An invalid observation only stops the auxiliary request.
        self.drive(instance, scope, &cancel.child_token()).await
    }

    async fn drive(
        self,
        instance: &crate::manifest::FrozenRuntimeInstance,
        scope: EpisodeScope,
        cancel: &CancellationToken,
    ) -> Result<String, TaskFailure> {
        use TaskFailure::*;
        let mut binding = self.binding.clone();
        let permission = RuntimePermissionTranslator::ReadOnly;
        if !(self.authority)() || cancel.is_cancelled() {
            return Err(Unavailable);
        }
        admit_worker_instance(instance, &binding, permission)
            .await
            .map_err(|_| Unavailable)?;
        let directory = tempfile::tempdir().map_err(|_| Unavailable)?;
        let mut identity = RuntimeFrozenIdentity {
            control_fingerprint: None,
            fast_mode: binding.fast_mode,
            run_runtime_kind: instance.kind(),
            runtime_instance_id: instance.instance.settings.instance_id.clone(),
            manifest_id: Some(instance.manifest().id.clone()),
            instance_config_fingerprint: Some(
                peer_protocol::javascript_json_digest(&serde_json::json!(
                    instance.instance.settings
                ))
                .map_err(|_| Unavailable)?,
            ),
            model_provider_id: None,
            model: binding.model.clone(),
            effort: binding.effort.clone(),
            profile_revision: None,
            account_scope: None,
            account_usage_revision: None,
            worktree_id: None,
            run_id: scope.run,
            turn_id: scope.turn,
            attempt_id: scope.attempt,
        };
        let resources = ExternalLaunchResources::prepare(
            ExternalGatewayRequest {
                home: self.home,
                conversation: self.logical,
                workspace: self.workspace,
                matter: scope.matter.as_deref(),
                role: "project_agent",
                instance,
                identity: &identity,
                model_selection: self.model_selection,
            },
            cancel,
        )
        .await
        .map_err(|_| Unavailable)?;
        if let Some(model) = resources.model() {
            if scope.transcript.is_handoff_summary() && binding.model.as_deref() != Some(model) {
                return Err(Unavailable);
            }
            binding.model = Some(model.into());
            identity.model = binding.model.clone()
        }
        let bridge = WorkerBridge::with_access(instance.kind(), permission.peer_native())
            .map_err(|_| Unavailable)?;
        let transport = WorkerTransport {
            primary: None,
            home: self.home,
            cwd: directory.path(),
            instance,
            binding: &binding,
            permissions: permission,
            resume: None,
            unknown_outcome: false,
            attachment_root: None,
            verified_read_roots: Vec::new(),
        };
        let response_limit = if scope.transcript.is_handoff_summary() {
            super::process::REQUEST_LIMIT
        } else {
            65536
        };
        let mut response = String::new();
        let mut invalid = false;
        let mut observe = |event| match event {
            WorkerObservation::Text(text)
                if response.len().saturating_add(text.len()) <= response_limit =>
            {
                response.push_str(&text)
            }
            WorkerObservation::Timing(_)
            | WorkerObservation::Thinking(_)
            | WorkerObservation::ProtocolTerminal(_) => {}
            _ => {
                invalid = true;
                cancel.cancel()
            }
        };
        let mut freeze = |f: &RuntimeFrozenIdentity, native: &str| {
            if native.is_empty()
                || !(self.authority)()
                || f.runtime_instance_id != instance.instance.settings.instance_id
                || binding
                    .model
                    .as_ref()
                    .is_some_and(|model| f.model.as_ref() != Some(model))
            {
                return Err("runtime_authority_changed");
            }
            Ok(())
        };
        let episode = WorkerEpisode {
            tools: None,
            identity,
            transcript: scope.transcript,
            prompt: self.prompt,
            prompt_without_control: None,
            cancel,
            authority: self.authority,
            authority_check: None,
            freeze: &mut freeze,
            observe: &mut observe,
        };
        match resources.run(transport.run(&bridge, episode)).await {
            Ok(WorkerCompletion::Completed) if !invalid && (self.authority)() => Ok(response),
            Ok(WorkerCompletion::Failed) => Err(Failed),
            _ => Err(Unknown),
        }
    }
}

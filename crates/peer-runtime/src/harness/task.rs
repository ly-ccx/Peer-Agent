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
        let (mut binding, instance) = RuntimeInstanceStore::new(self.home)
            .freeze_worker(None, Some(self.binding))
            .map_err(|_| Unavailable)?;
        let permission = RuntimePermissionTranslator::ReadOnly;
        if !(self.authority)() || cancel.is_cancelled() {
            return Err(Unavailable);
        }
        admit_worker_instance(&instance, &binding, permission)
            .await
            .map_err(|_| Unavailable)?;
        let directory = tempfile::tempdir().map_err(|_| Unavailable)?;
        let mut identity = RuntimeFrozenIdentity {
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
            run_id: self.claim.run().to_owned(),
            turn_id: match &self.claim {
                TransportClaim::Gate(t) => t.attempt.clone(),
                TransportClaim::Mail(t) => t.attempt.clone(),
                TransportClaim::Input(t) => t.turn.clone(),
            },
            attempt_id: self.claim.attempt().to_owned(),
        };
        let resources = ExternalLaunchResources::prepare(
            ExternalGatewayRequest {
                home: self.home,
                conversation: self.logical,
                workspace: self.claim.workspace(),
                matter: self.claim.matter(),
                role: "project_agent",
                instance: &instance,
                identity: &identity,
                model_selection: self.model_selection,
            },
            cancel,
        )
        .await
        .map_err(|_| Unavailable)?;
        if let Some(model) = resources.model() {
            binding.model = Some(model.into());
            identity.model = binding.model.clone()
        }
        let bridge = WorkerBridge::with_access(instance.kind(), permission.peer_native())
            .map_err(|_| Unavailable)?;
        let transport = WorkerTransport {
            primary: None,
            home: self.home,
            cwd: directory.path(),
            instance: &instance,
            binding: &binding,
            permissions: permission,
            resume: None,
            unknown_outcome: false,
            attachment_root: None,
        };
        let mut response = String::new();
        let mut invalid = false;
        let mut observe = |event| match event {
            WorkerObservation::Text(text) if response.len().saturating_add(text.len()) <= 65536 => {
                response.push_str(&text)
            }
            WorkerObservation::Thinking(_) | WorkerObservation::ProtocolTerminal(_) => {}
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
            transcript: HarnessTranscript::task(self.home, self.logical, self.claim),
            prompt: self.prompt,
            prompt_without_control: None,
            cancel,
            authority: self.authority,
            freeze: &mut freeze,
            observe: &mut observe,
        };
        match resources.run(transport.run(&bridge, episode)).await {
            Ok(WorkerCompletion::Completed) if !invalid && (self.authority)() => {
                let candidate: Candidate = serde_json::from_str(&response).map_err(|_| Failed)?;
                if candidate.reply.trim().is_empty() || candidate.reply.len() > 16384 {
                    return Err(Failed);
                }
                Ok(candidate.reply)
            }
            Ok(WorkerCompletion::Failed) => Err(Failed),
            _ => Err(Unknown),
        }
    }
}

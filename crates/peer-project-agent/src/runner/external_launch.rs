use super::external_control::ExternalControlProvider;
use crate::{BotProfileStore, ProjectError};
use peer_protocol::{
    runtime_harness::RuntimeFrozenIdentity,
    runtime_manifest::{RuntimeAuthMode, RuntimePermissionLevel},
};
use peer_runtime::{
    CancellationToken,
    control_mcp::{ControlTool, McpScopeSpec, project_control_capabilities},
    harness::{
        ExternalGatewayRequest, ExternalLaunchResources, HarnessRole, RuntimePermissionTranslator,
    },
    manifest::FrozenRuntimeInstance,
    providers::CapabilityProvider,
};
use std::path::Path;

pub(crate) struct ExternalTurn<'a> {
    pub home: &'a Path,
    pub workspace: &'a str,
    pub root: &'a Path,
    pub permission: RuntimePermissionTranslator,
    pub conversation: &'a str,
    pub matter: Option<&'a str>,
    /// Supervisor session id when this turn is a Matter run. It is the
    /// directory name under `runs/<run_id>/`.
    pub matter_run_id: Option<&'a str>,
    pub role: HarnessRole,
}

impl ExternalTurn<'_> {
    pub async fn launch_resources(
        &self,
        instance: &FrozenRuntimeInstance,
        identity: &RuntimeFrozenIdentity,
        cancel: &CancellationToken,
    ) -> Result<(ExternalLaunchResources, Option<ControlProjection>), ProjectError> {
        let role = match self.role {
            HarnessRole::Direct => "project_agent",
            HarnessRole::Worker => "work_session",
        };
        let model = if instance.instance.settings.auth_mode == RuntimeAuthMode::PeerGateway {
            let profile = BotProfileStore::new(self.home).read_strict(self.workspace)?;
            Some(
                peer_runtime::model_catalog::resolve_role_model(
                    self.home,
                    role,
                    profile.as_ref().and_then(|p| p.model_policy.as_ref()),
                    None,
                    identity.model.as_deref(),
                    None,
                    false,
                )
                .map_err(|error| ProjectError::code(error.code))?
                .selection,
            )
        } else {
            None
        };
        let mut launch = ExternalLaunchResources::prepare(
            ExternalGatewayRequest {
                home: self.home,
                conversation: self.conversation,
                workspace: self.workspace,
                matter: self.matter,
                role,
                instance,
                identity,
                model_selection: model.as_ref(),
            },
            cancel,
        )
        .await
        .map_err(ProjectError::code)?;
        if !instance.manifest().capabilities.mcp_injection {
            return Ok((launch, None));
        }
        let mut allowed_tools = std::collections::BTreeSet::from([ControlTool::WorkspaceRead]);
        let policy = crate::memory::policy::effective_memory_policy(self.home, self.workspace);
        if policy.use_memory {
            allowed_tools.insert(ControlTool::MemoryRead);
        }
        let permission_tier = match self.permission {
            RuntimePermissionTranslator::ReadOnly => RuntimePermissionLevel::Readonly,
            RuntimePermissionTranslator::Ask => RuntimePermissionLevel::Ask,
            RuntimePermissionTranslator::AutoWorkspace => RuntimePermissionLevel::AutoWorkspace,
            RuntimePermissionTranslator::FullAccess => RuntimePermissionLevel::FullAccess,
        };
        if self.matter.is_some() {
            allowed_tools.insert(ControlTool::MatterRead);
        }
        if permission_tier != RuntimePermissionLevel::Readonly {
            if policy.allows_collection() {
                allowed_tools.insert(ControlTool::MemoryPropose);
            }
            if self.matter.is_some() {
                allowed_tools.insert(ControlTool::MatterUpdate);
                allowed_tools.insert(ControlTool::MatterPost);
                allowed_tools.insert(ControlTool::MatterSubmit);
            }
        }
        let run_id = self
            .matter_run_id
            .unwrap_or(identity.run_id.as_str())
            .to_owned();
        let scope = McpScopeSpec {
            bot_id: self.workspace.into(),
            workspace_id: self.workspace.into(),
            run_id: run_id.clone(),
            attempt_id: identity.attempt_id.clone(),
            instance_id: instance.instance.settings.instance_id.clone(),
            matter_id: self.matter.map(str::to_owned),
            session_id: Some(self.conversation.into()),
            spec_path: self.matter.map(|_| "spec.md".to_owned()),
            report_target_path: Some(format!("runs/{run_id}/report.md")),
            allowed_tools,
            permission_tier,
            allow_global_memory: false,
            mail: None,
        };
        let capabilities = project_control_capabilities(&scope);
        launch
            .mount_control(instance, scope)
            .await
            .map_err(ProjectError::code)?;
        let provider = ExternalControlProvider {
            workspace_id: self.workspace.into(),
            conversation_id: self.conversation.into(),
            root: self.root.to_owned(),
            matter_id: self.matter.map(str::to_owned),
            run_id,
        };
        Ok((
            launch,
            Some(ControlProjection {
                capabilities,
                provider,
            }),
        ))
    }
}

pub(crate) struct ControlProjection {
    capabilities: Vec<String>,
    provider: ExternalControlProvider,
}

impl ControlProjection {
    pub fn include(
        control: Option<&Self>,
        allowed: &mut Vec<String>,
        providers: &mut Vec<Box<dyn CapabilityProvider>>,
    ) {
        if let Some(control) = control {
            allowed.extend(control.capabilities.iter().cloned());
            providers.push(Box::new(control.provider.clone()));
        }
    }
}

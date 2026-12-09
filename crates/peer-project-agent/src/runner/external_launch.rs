use super::external_control::{ExternalControlProvider, GlobalSteward};
use crate::{BotProfile, BotProfileStore, ProjectError};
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
    /// Live lease and review ports for the global main Bot. Workers leave this
    /// empty, so cross-project steward tools stay unmounted.
    pub steward: Option<GlobalSteward>,
}

pub(crate) const STEWARD_CONTEXT_NOTE: &str = "This engine does not support Peer Control MCP. Cross-project steward tools are unavailable; conversation and sandbox file access still work.";

/// Keep this sentence identical to `DIRECT_LEAD_INSTRUCTIONS` in peer-runtime.
/// Peer Control does not expose `matter_dispatch`, so this note must not name it.
pub(crate) const DIRECT_LEAD_NOTE: &str = "You are this project's lead. Keep the chat responsive. Answer directly and briefly from facts this turn actually observed. Use only tools listed for this turn. Do not invent a tool that is not in that list.";

const DIRECT_LEAD_WITHOUT_CONTROL: &str = "You are this project's lead. Keep the chat responsive. Answer directly and briefly from facts this turn actually observed. Use only tools listed for this turn. Do not invent a tool that is not in that list. This engine does not support Peer Control MCP. Cross-project steward tools are unavailable; conversation and sandbox file access still work.";

fn direct_context_note(
    role: HarnessRole,
    matter_thread: bool,
    mcp: bool,
    is_global: bool,
) -> Option<&'static str> {
    let lead = matches!(role, HarnessRole::Direct) && !matter_thread;
    let steward = !mcp && is_global;
    match (lead, steward) {
        (true, true) => Some(DIRECT_LEAD_WITHOUT_CONTROL),
        (true, false) => Some(DIRECT_LEAD_NOTE),
        (false, true) => Some(STEWARD_CONTEXT_NOTE),
        (false, false) => None,
    }
}

pub(crate) struct ExternalLaunch {
    pub resources: ExternalLaunchResources,
    pub control: Option<ControlProjection>,
    pub context_note: Option<&'static str>,
}

pub(crate) fn with_context_note(note: Option<&str>, prompt: String) -> String {
    match note {
        Some(note) => format!("{note}\n\n{prompt}"),
        None => prompt,
    }
}

impl ExternalTurn<'_> {
    pub async fn launch_resources(
        &self,
        instance: &FrozenRuntimeInstance,
        identity: &RuntimeFrozenIdentity,
        cancel: &CancellationToken,
    ) -> Result<ExternalLaunch, ProjectError> {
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
        let profile = BotProfileStore::new(self.home).read(self.workspace);
        let is_global = profile.as_ref().is_some_and(BotProfile::is_global);
        let mcp = instance.manifest().capabilities.mcp_injection;
        let context_note = direct_context_note(self.role, self.matter.is_some(), mcp, is_global);
        if !mcp {
            return Ok(ExternalLaunch {
                resources: launch,
                control: None,
                context_note,
            });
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
        let mut scope = McpScopeSpec {
            bot_id: self.workspace.into(),
            workspace_id: self.workspace.into(),
            run_id: run_id.clone(),
            attempt_id: identity.attempt_id.clone(),
            instance_id: instance.instance.settings.instance_id.clone(),
            matter_id: self.matter.map(str::to_owned),
            session_id: Some(self.conversation.into()),
            spec_path: self.matter.and_then(|id| {
                peer_store::MatterFiles::new(self.home)
                    .managed_path(id, "spec.md")
                    .ok()
                    .map(|path| path.display().to_string())
            }),
            report_target_path: self
                .matter
                .and_then(|id| {
                    peer_store::MatterFiles::new(self.home)
                        .managed_path(id, &format!("runs/{run_id}/report.md"))
                        .ok()
                        .map(|path| path.display().to_string())
                })
                .or_else(|| Some(format!("runs/{run_id}/report.md"))),
            allowed_tools,
            permission_tier,
            allow_global_memory: is_global,
            mail: None,
        };
        if is_global && self.steward.is_some() {
            scope.allowed_tools.insert(ControlTool::GlobalBotsList);
            scope.allowed_tools.insert(ControlTool::GlobalBotInspect);
            if permission_tier != RuntimePermissionLevel::Readonly {
                scope.allowed_tools.insert(ControlTool::GlobalBotCreate);
                scope.allowed_tools.insert(ControlTool::RoutineManage);
            }
            let recipients = mail_recipients(self.home, self.workspace);
            if !recipients.is_empty() {
                scope.mail = Some(peer_runtime::control_mcp::MailScope {
                    allowed_recipients: recipients,
                    parent_delivery_id: None,
                    hop_count: 0,
                    max_hops: 3,
                });
                scope.allowed_tools.insert(ControlTool::InterBotMail);
            }
        }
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
            is_global,
            steward: self.steward.clone(),
        };
        Ok(ExternalLaunch {
            resources: launch,
            control: Some(ControlProjection {
                capabilities,
                provider,
            }),
            context_note,
        })
    }
}

fn mail_recipients(home: &Path, self_id: &str) -> std::collections::BTreeSet<String> {
    let profiles = BotProfileStore::new(home);
    let Ok(entries) = crate::ProjectRegistry::new(home).list() else {
        return std::collections::BTreeSet::new();
    };
    entries
        .into_iter()
        .filter_map(|entry| {
            let id = entry.workspace_id;
            if id == self_id {
                return None;
            }
            profiles
                .read(&id)
                .filter(|profile| profile.is_active())
                .map(|_| id)
        })
        .collect()
}

/// The native runner sets these flags after opening a direct turn. External
/// engines share that executor, so a global Peer must opt into once-approval
/// and a remote entry must keep project writes closed.
pub(crate) fn admit_external_direct_turn(
    executor: &mut peer_runtime::conversation_host::DirectTurnToolExecutor<'_>,
    global: bool,
    remote: bool,
) {
    if global {
        executor.require_global_local_approval();
    }
    if remote {
        executor.restrict_remote();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_direct_lead_stays_inside_the_control_tool_list() {
        assert!(!DIRECT_LEAD_NOTE.contains("matter_dispatch"));
        assert!(!DIRECT_LEAD_NOTE.contains("spawn_session"));
        assert!(DIRECT_LEAD_NOTE.contains("facts this turn actually observed"));
        assert!(DIRECT_LEAD_NOTE.contains("Do not invent a tool"));
        assert!(DIRECT_LEAD_WITHOUT_CONTROL.starts_with(DIRECT_LEAD_NOTE));
        assert!(DIRECT_LEAD_WITHOUT_CONTROL.contains(STEWARD_CONTEXT_NOTE));
        assert_eq!(
            direct_context_note(HarnessRole::Direct, false, true, false),
            Some(DIRECT_LEAD_NOTE)
        );
        assert_eq!(
            direct_context_note(HarnessRole::Direct, false, false, true),
            Some(DIRECT_LEAD_WITHOUT_CONTROL)
        );
        assert_eq!(
            direct_context_note(HarnessRole::Worker, false, true, false),
            None
        );
        assert_eq!(
            direct_context_note(HarnessRole::Direct, true, true, false),
            None
        );
        let prompt = with_context_note(Some(DIRECT_LEAD_NOTE), "Fix the card layout.".into());
        assert!(prompt.starts_with("You are this project's lead."));
        assert!(prompt.ends_with("Fix the card layout."));
    }
}

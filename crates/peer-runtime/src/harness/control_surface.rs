//! The attempt owns exactly one projection, regardless of transport.
use super::managed_cli::Alias;
use crate::{
    control_mcp::{ControlTool, McpScopeSpec},
    manifest::FrozenRuntimeInstance,
};
use peer_protocol::runtime_manifest::{RuntimeCategory, RuntimeManifest, RuntimePermissionLevel};
use std::{collections::BTreeSet, path::Path};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlSurfaceMode {
    CliFirst,
    ThinReadOnlyMcp,
    None,
}
pub struct ControlPlan {
    mode: ControlSurfaceMode,
    tools: BTreeSet<ControlTool>,
    pub(super) alias: Option<Alias>,
    pub(super) root: std::path::PathBuf,
}
impl ControlPlan {
    pub fn mode(&self) -> ControlSurfaceMode {
        self.mode
    }
    pub fn tools(&self) -> &BTreeSet<ControlTool> {
        &self.tools
    }
    pub async fn prepare(
        instance: &FrozenRuntimeInstance,
        scope: &McpScopeSpec,
        root: &Path,
    ) -> Self {
        let manifest = instance.manifest();
        let verified = scope.permission_tier != RuntimePermissionLevel::Readonly
            && manifest.capabilities.managed_cli_control
            && manifest.capabilities.approval_bridge
            && super::instance::verified_control_shell(instance).await;
        Self::resolve(manifest, scope, root, verified)
    }
    pub(super) fn resolve(
        manifest: &RuntimeManifest,
        scope: &McpScopeSpec,
        root: &Path,
        verified: bool,
    ) -> Self {
        use ControlSurfaceMode::*;
        let mut plan = Self {
            mode: None,
            tools: BTreeSet::new(),
            alias: Option::None,
            root: root.to_owned(),
        };
        if manifest.category == RuntimeCategory::Builtin {
            return plan;
        }
        let readonly = scope.permission_tier == RuntimePermissionLevel::Readonly;
        let caps = &manifest.capabilities;
        let tools: BTreeSet<_> = scope
            .allowed_tools
            .iter()
            .copied()
            .filter(|tool| scope.permits(*tool) && (!readonly || tool.thin_read()))
            .collect();
        if tools.is_empty() {
            return plan;
        }
        if readonly && caps.mcp_injection {
            plan.mode = ThinReadOnlyMcp;
        } else if !readonly
            && verified
            && caps.managed_cli_control
            && caps.approval_bridge
            && let Ok(alias) = Alias::create()
        {
            plan.alias = Some(alias);
            plan.mode = CliFirst;
        } else {
            return plan;
        }
        plan.tools = tools;
        plan
    }
}
impl ControlTool {
    pub(crate) fn thin_read(self) -> bool {
        matches!(
            self,
            Self::WorkspaceRead
                | Self::MemoryRead
                | Self::GlobalBotsList
                | Self::GlobalBotInspect
                | Self::MatterList
                | Self::MatterRead
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{harness::HarnessRole, manifest::ManifestCatalog};
    use ControlSurfaceMode::*;
    #[test]
    fn verified_cli_does_not_require_http_injection_or_share_attempts() {
        let mut engine = ManifestCatalog::get("opencode").unwrap().clone();
        let mut spec = McpScopeSpec {
            bot_id: "b".into(),
            workspace_id: "ws".into(),
            run_id: "r".into(),
            attempt_id: "a".into(),
            instance_id: "i".into(),
            role: HarnessRole::Direct,
            matter_id: Option::None,
            session_id: Option::None,
            spec_path: Option::None,
            report_target_path: Option::None,
            allowed_tools: ControlTool::ALL.into(),
            permission_tier: RuntimePermissionLevel::Ask,
            allow_global_memory: false,
            mail: Option::None,
        };
        let root = tempfile::tempdir().unwrap();
        let build = |m: &RuntimeManifest, s: &McpScopeSpec, ready| {
            ControlPlan::resolve(m, s, root.path(), ready)
        };
        assert_eq!(build(&engine, &spec, false).mode(), None);
        engine.capabilities.mcp_injection = false;
        let one = build(&engine, &spec, true);
        let two = build(&engine, &spec, true);
        assert_eq!(one.mode(), CliFirst);
        assert!(one.tools().contains(&ControlTool::MatterDispatch));
        assert!(!one.tools().contains(&ControlTool::MatterSubmit));
        assert!(!one.tools().contains(&ControlTool::BrowserUse));
        assert!(!one.tools().contains(&ControlTool::MailSend));
        let first = one.alias.as_ref().unwrap().path();
        let second = two.alias.as_ref().unwrap().path();
        assert_ne!(first, second);
        assert!(same_file::is_same_file(&first, &second).unwrap());
        drop(one);
        assert!(!first.exists() && second.exists());
        spec.permission_tier = RuntimePermissionLevel::Readonly;
        assert_eq!(build(&engine, &spec, true).mode(), None);
        engine.capabilities.mcp_injection = true;
        let read = build(&engine, &spec, true);
        assert_eq!(read.mode(), ThinReadOnlyMcp);
        assert_eq!(read.tools().len(), 6);
        assert!(read.alias.is_none());
        spec.allowed_tools.clear();
        assert_eq!(build(&engine, &spec, true).mode(), None);
    }
}

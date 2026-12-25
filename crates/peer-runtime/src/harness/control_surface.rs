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
    FullMcp,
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
    /// Absence of a verifiable executable disables native resume, never the
    /// logical history. No port, bearer, alias or attempt id is included.
    pub async fn fingerprint(
        &self,
        instance: &FrozenRuntimeInstance,
        scope: &McpScopeSpec,
        global: bool,
    ) -> Option<String> {
        let launch = super::instance::resolve_instance(instance).await.ok()?;
        let mut tools = self
            .tools
            .iter()
            .map(|t| (t.wire_name(), t.definition(scope)))
            .collect::<Vec<_>>();
        tools.sort_by_key(|t| t.0);
        let variant = serde_json::json!([
            "peer-control/v2",
            std::env::consts::OS,
            std::env::consts::ARCH,
            format!("{:?}", self.mode),
            format!("{:?}", scope.role),
            scope.permission_tier,
            global,
            scope.matter_id,
            scope.allow_global_memory,
            tools
        ]);
        let base = super::instance::launch_fingerprint(instance, &launch, variant).ok()?;
        tokio::task::spawn_blocking(move || {
            use sha2::{Digest, Sha256};
            let mut hash = Sha256::new();
            hash.update(base);
            let files = std::iter::once(launch.program).chain(launch.pi_command);
            #[cfg(windows)]
            let files = files.chain(launch.script);
            for path in files {
                let mut f = std::fs::File::open(path).ok()?;
                if !f.metadata().ok()?.is_file() {
                    return None;
                }
                let mut content = Sha256::new();
                std::io::copy(&mut f, &mut content).ok()?;
                hash.update(content.finalize());
            }
            Some(format!("{:x}", hash.finalize()))
        })
        .await
        .ok()
        .flatten()
    }
    pub fn prepare(
        instance: &FrozenRuntimeInstance,
        scope: &McpScopeSpec,
        root: &Path,
    ) -> Result<Self, &'static str> {
        // Production CLI-First: dual-stack UDS + loopback transport, private
        // attempt-scoped `peer` alias, and AST-verified approval fast-pass are
        // wired across ACP, Codex, and Claude Code. `Readonly` stays on
        // `ThinReadOnlyMcp`, and any manifest with `managed_cli_control = false`
        // falls back cleanly to `FullMcp`.
        Self::resolve(instance.manifest(), scope, root, true)
    }
    pub(super) fn resolve(
        manifest: &RuntimeManifest,
        scope: &McpScopeSpec,
        root: &Path,
        verified: bool,
    ) -> Result<Self, &'static str> {
        use ControlSurfaceMode::*;
        let mut plan = Self {
            mode: None,
            tools: BTreeSet::new(),
            alias: Option::None,
            root: root.to_owned(),
        };
        if manifest.category == RuntimeCategory::Builtin {
            return Ok(plan);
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
            return Err("runtime_control_empty");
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
        } else if !readonly && caps.mcp_injection && caps.approval_bridge {
            plan.mode = FullMcp;
        } else if !readonly && !caps.approval_bridge {
            return Err("runtime_control_approval_unavailable");
        } else {
            return Err("runtime_control_mcp_unavailable");
        }
        plan.tools = tools;
        Ok(plan)
    }
}
impl ControlTool {
    pub(crate) fn thin_read(self) -> bool {
        matches!(
            self,
            Self::GroupList
                | Self::GroupRead
                | Self::WorkspaceRead
                | Self::WorkspaceList
                | Self::WorkspaceSearch
                | Self::GitQuery
                | Self::ReadOnlyExec
                | Self::MemoryRead
                | Self::GlobalBotsList
                | Self::GlobalBotInspect
                | Self::MatterList
                | Self::MatterRead
                | Self::MatterDiagnostics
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
            group_principal: Option::None,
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
            ControlPlan::resolve(m, s, root.path(), ready).unwrap()
        };
        assert_eq!(ManifestCatalog::list().len(), 49);
        for m in ManifestCatalog::list() {
            for tier in [
                RuntimePermissionLevel::Ask,
                RuntimePermissionLevel::AutoWorkspace,
                RuntimePermissionLevel::FullAccess,
                RuntimePermissionLevel::Readonly,
            ] {
                spec.permission_tier = tier;
                let p = build(m, &spec, true);
                assert_eq!(
                    p.mode(),
                    if m.category == RuntimeCategory::Builtin {
                        None
                    } else if tier == RuntimePermissionLevel::Readonly {
                        ThinReadOnlyMcp
                    } else {
                        CliFirst
                    },
                    "{} ({tier:?})",
                    m.id
                );
                assert_eq!(
                    p.alias.is_some(),
                    p.mode() == CliFirst,
                    "{} ({tier:?})",
                    m.id
                );
                // When verified=false (e.g. terminal-less fallback), non-Readonly falls back to FullMcp.
                let fallback = build(m, &spec, false);
                assert_eq!(
                    fallback.mode(),
                    if m.category == RuntimeCategory::Builtin {
                        None
                    } else if tier == RuntimePermissionLevel::Readonly {
                        ThinReadOnlyMcp
                    } else {
                        FullMcp
                    },
                    "{} fallback ({tier:?})",
                    m.id
                );
                assert!(fallback.alias.is_none());
            }
        }
        spec.permission_tier = RuntimePermissionLevel::Ask;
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
        assert!(ControlPlan::resolve(&engine, &spec, root.path(), true).is_err());
        engine.capabilities.mcp_injection = true;
        let read = build(&engine, &spec, true);
        assert_eq!(read.mode(), ThinReadOnlyMcp);
        assert_eq!(read.tools().len(), 11);
        assert!(read.tools().contains(&ControlTool::MatterDiagnostics));
        assert!(read.alias.is_none());
        spec.allowed_tools.clear();
        assert!(ControlPlan::resolve(&engine, &spec, root.path(), true).is_err());
    }
}

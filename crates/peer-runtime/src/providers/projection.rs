//! Mode and allowlist membership is decided before cognition and enforced again
//! by prepare's immutable projection lookup. Visibility is never permission.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeMode {
    Chat,
    Plan,
    Goal,
    Explorer,
    Compact,
    System,
    ProjectAgent,
    MemoryCurator,
}
impl RuntimeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Plan => "plan",
            Self::Goal => "goal",
            Self::Explorer => "explorer",
            Self::Compact => "compact",
            Self::System => "system",
            Self::ProjectAgent => "project_agent",
            Self::MemoryCurator => "memory_curator",
        }
    }
}
impl std::str::FromStr for RuntimeMode {
    type Err = HostError;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "chat" => Ok(Self::Chat),
            "plan" => Ok(Self::Plan),
            "goal" => Ok(Self::Goal),
            "explorer" => Ok(Self::Explorer),
            "compact" => Ok(Self::Compact),
            "system" => Ok(Self::System),
            "project_agent" => Ok(Self::ProjectAgent),
            "memory_curator" => Ok(Self::MemoryCurator),
            _ => Err(HostError("runtime_mode_invalid")),
        }
    }
}
fn available(manifest: &Value, mode: RuntimeMode) -> Result<bool, HostError> {
    let scopes = match manifest.get("modeScopes") {
        None => &[][..],
        Some(Value::Array(scopes))
            if scopes.iter().all(|v| {
                v.as_str()
                    .is_some_and(|s| !peer_protocol::javascript_trim(s).is_empty())
            }) =>
        {
            scopes.as_slice()
        }
        _ => return Err(HostError("manifest_invalid")),
    };
    if scopes.is_empty() {
        return Ok(matches!(
            mode,
            RuntimeMode::Chat | RuntimeMode::Plan | RuntimeMode::Goal
        ));
    }
    Ok(scopes.iter().any(|s| s == mode.as_str()))
}
impl ProviderRegistry {
    pub(crate) fn project_direct_turn(
        &self,
        allowlist: &[String],
        mounted_aliases: Option<&[String]>,
    ) -> Result<RuntimeProjection, HostError> {
        let mut projection = self.project_with_targets(Some(allowlist))?;
        let mut selected = Vec::new();
        for tool in projection.tools.drain(..) {
            let mounted = tool.capability.starts_with(SKILL_PREFIX)
                || tool.capability.starts_with("local.mcp.");
            if (mounted && mounted_aliases.is_none_or(|names| names.contains(&tool.alias))
                || !mounted && allowlist.contains(&tool.capability))
                && (available(&tool.manifest, RuntimeMode::Chat)?
                    || available(&tool.manifest, RuntimeMode::ProjectAgent)?)
                && !matches!(
                    tool.alias.as_str(),
                    "update_plan" | "request_parent_input" | "notify_parent"
                )
                && (!tool.alias.starts_with("browser_")
                    || peer_protocol::browser::BrowserCapability::from_id(&tool.capability)
                        .is_some_and(|cap| cap.names().0 == tool.alias))
            {
                selected.push(tool);
            }
        }
        selected.sort_by(|a, b| (&a.capability, &a.alias).cmp(&(&b.capability, &b.alias)));
        projection.tools = selected;
        projection.refresh_id()?;
        Ok(projection)
    }
}

impl RuntimeProjection {
    pub fn excluding(mut self, excludes: impl Fn(&str) -> bool) -> Result<Self, HostError> {
        self.tools.retain(|tool| !excludes(&tool.capability));
        self.refresh_id()?;
        Ok(self)
    }

    pub(super) fn restrict(
        mut self,
        mode: RuntimeMode,
        allowlist: Option<&[String]>,
    ) -> Result<Self, HostError> {
        // Validate every manifest, including excluded definitions. A malformed
        // optional scope cannot silently acquire unscoped fallback behavior.
        let mut selected = Vec::with_capacity(self.tools.len());
        for tool in self.tools {
            if available(&tool.manifest, mode)?
                && allowlist.is_none_or(|ids| {
                    ids.contains(&tool.capability)
                        || tool.capability.starts_with(SKILL_PREFIX) && ids.contains(&tool.alias)
                })
            {
                selected.push(tool);
            }
        }
        self.tools = selected;
        self.refresh_id()?;
        Ok(self)
    }

    // Bind compatibility names only after the provider and role checks. The
    // same manifest, provider index and capability drive both spellings.
    pub(crate) fn add_worker_aliases(&mut self) -> Result<(), HostError> {
        for (canonical, alias) in [("list_files", "list_dir"), ("bash", "run_command")] {
            let Some(tool) = self.lookup(canonical) else {
                continue;
            };
            if self.lookup(alias).is_some() {
                return Err(HostError("projection_alias_conflict"));
            }
            let mut manifest = tool.manifest.clone();
            manifest["name"] = json!(alias);
            self.tools.push(ProjectedTool {
                alias: alias.into(),
                capability: tool.capability.clone(),
                provider: tool.provider,
                manifest,
            });
        }
        self.refresh_id()
    }

    fn refresh_id(&mut self) -> Result<(), HostError> {
        self.id = peer_protocol::javascript_json_digest(&json!(
            self.tools.iter().map(|t| &t.manifest).collect::<Vec<_>>()
        ))
        .map_err(|_| HostError("projection_limit"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;

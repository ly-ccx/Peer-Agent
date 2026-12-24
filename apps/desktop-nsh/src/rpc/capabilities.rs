//! Typed Wave 4 Skills (Installed, SkillHub Market, and ADR 136 preserved Qoder Market)
//! & MCP Services capability models aligned with `classic.skills.*` and `classic.mcp.*`.

#![forbid(unsafe_code)]

use peer_contract::responses::{InstalledServers, InstalledSkill, McpCapability};

/// Active tab inside `CapabilityWorkbench` (strictly preserves ADR 136 Qoder Market!).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CapabilityWorkbenchTab {
    #[default]
    InstalledSkills,
    SkillHubMarket,
    QoderMarket,
    McpServices,
}

/// Installed local or workspace Skill entry (`classic.skills.list`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InstalledSkillItem {
    pub skill_id: String,
    pub name: String,
    pub summary: String,
    pub version: String,
    pub source_label: String,
    pub scope_workspace_id: Option<String>,
    pub enabled: bool,
    pub detail_markdown: String,
}

/// Marketplace Skill catalog entry (shared by SkillHub and ADR 136 Qoder Market).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MarketplaceSkillItem {
    pub slug: String,
    pub name: String,
    pub summary: String,
    pub author: String,
    pub category: String,
    pub market_source: String,
    pub downloads_label: String,
    pub installed: bool,
    pub detail_markdown: String,
}

/// Single projected tool exposed by an MCP server after Runtime Projection.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct McpProjectedTool {
    pub name: String,
    pub description: String,
    pub visible: bool,
}

/// Registered MCP Server record (`classic.mcp.listInstalled` + `listCapabilities`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct McpServerRecord {
    pub server_id: String,
    pub name: String,
    pub transport: String,
    pub endpoint_or_command: String,
    pub enabled: bool,
    pub connected: bool,
    pub requires_oauth: bool,
    pub oauth_authorized: bool,
    pub last_status: String,
    pub projected_tools: Vec<McpProjectedTool>,
}

/// Complete Skills + SkillHub + ADR 136 Qoder + MCP Workbench state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CapabilityWorkbenchState {
    pub installed_skills: Vec<InstalledSkillItem>,
    pub skillhub_items: Vec<MarketplaceSkillItem>,
    pub skillhub_categories: Vec<String>,
    pub qoder_items: Vec<MarketplaceSkillItem>,
    pub qoder_taxonomies: Vec<String>,
    pub mcp_servers: Vec<McpServerRecord>,
    pub target_workspace_id: String,
    pub last_feedback: Option<String>,
}

pub fn decode_installed_skills(rows: &[InstalledSkill]) -> Vec<InstalledSkillItem> {
    rows.iter()
        .filter_map(|s| {
            let skill_id = s
                .skill_id
                .clone()
                .or_else(|| s.id.clone())
                .or_else(|| s.name.clone())?;
            let name = s.name.clone().unwrap_or_else(|| skill_id.clone());
            Some(InstalledSkillItem {
                skill_id,
                name,
                summary: s
                    .description
                    .clone()
                    .or_else(|| s.when_to_use.clone())
                    .or_else(|| s.summary.clone())
                    .unwrap_or_default(),
                version: s.version.clone().unwrap_or_default(),
                source_label: s
                    .source
                    .clone()
                    .or_else(|| s.scope.clone())
                    .unwrap_or_default(),
                scope_workspace_id: s.workspace_id.clone().or_else(|| s.workspace_path.clone()),
                enabled: s.enabled.unwrap_or(true),
                detail_markdown: s
                    .body
                    .clone()
                    .or_else(|| s.markdown.clone())
                    .or_else(|| s.when_to_use.clone())
                    .unwrap_or_default(),
            })
        })
        .collect()
}

pub fn decode_mcp_servers(
    installed: &InstalledServers,
    caps: Option<&[McpCapability]>,
) -> Vec<McpServerRecord> {
    let rows = match installed {
        InstalledServers::Other(_) => return Vec::new(),
        InstalledServers::Current(rows) | InstalledServers::Legacy { servers: rows } => rows,
    };
    rows.iter()
        .map(|s| {
            let mut tools: Vec<_> = s
                .tools
                .iter()
                .flatten()
                .map(|t| McpProjectedTool {
                    name: t.name.clone(),
                    description: t.description.clone().unwrap_or_default(),
                    visible: t.visible.unwrap_or(true),
                })
                .collect();
            for cap in caps
                .unwrap_or_default()
                .iter()
                .filter(|c| c.provider_id.as_ref() == Some(&s.id))
            {
                let name = cap
                    .origin
                    .as_ref()
                    .and_then(|o| o.tool_name.as_ref())
                    .unwrap_or(&cap.name);
                if !tools.iter().any(|t| &t.name == name) {
                    tools.push(McpProjectedTool {
                        name: name.clone(),
                        description: cap.description.clone().unwrap_or_default(),
                        visible: true,
                    })
                }
            }
            let status = s
                .health
                .as_ref()
                .map(|h| h.status.as_str())
                .unwrap_or("unknown");
            McpServerRecord {
                server_id: s.id.clone(),
                name: s
                    .display_name
                    .clone()
                    .or_else(|| s.name.clone())
                    .unwrap_or_else(|| s.id.clone()),
                transport: s.transport.clone().unwrap_or_else(|| "stdio".into()),
                endpoint_or_command: s
                    .url_preview
                    .clone()
                    .or_else(|| s.command_preview.clone())
                    .or_else(|| s.server_url.clone())
                    .unwrap_or_default(),
                enabled: s.enabled.unwrap_or(true),
                connected: matches!(status, "healthy" | "ready" | "connected"),
                requires_oauth: s
                    .auth
                    .as_ref()
                    .and_then(|a| a.mode.as_deref())
                    .is_some_and(|m| m.contains("oauth")),
                oauth_authorized: s
                    .auth
                    .as_ref()
                    .and_then(|a| a.configured.or(a.has_credential))
                    .unwrap_or_default(),
                last_status: s
                    .health
                    .as_ref()
                    .and_then(|h| h.message.clone())
                    .filter(|m| !m.trim().is_empty())
                    .unwrap_or_else(|| status.into()),
                projected_tools: tools,
            }
        })
        .collect()
}

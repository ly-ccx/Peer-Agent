//! Typed Wave 4 Skills (Installed, SkillHub Market, and ADR 136 preserved Qoder Market)
//! & MCP Services capability models aligned with `classic.skills.*` and `classic.mcp.*`.

#![forbid(unsafe_code)]

use serde_json::Value;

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

/// Decodes `classic.skills.list` JSON into [`InstalledSkillItem`]s.
pub fn decode_installed_skills(raw: &Value) -> Vec<InstalledSkillItem> {
    let arr = raw
        .as_array()
        .or_else(|| raw.get("items").and_then(Value::as_array))
        .or_else(|| raw.get("skills").and_then(Value::as_array));
    let Some(items) = arr else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|s| {
            let skill_id = s
                .get("skillId")
                .or_else(|| s.get("id"))
                .or_else(|| s.get("name"))
                .and_then(Value::as_str)?
                .to_owned();
            let name = s
                .get("name")
                .or_else(|| s.get("title"))
                .and_then(Value::as_str)
                .unwrap_or(&skill_id)
                .to_owned();
            Some(InstalledSkillItem {
                skill_id,
                name,
                summary: s
                    .get("description")
                    .or_else(|| s.get("whenToUse"))
                    .or_else(|| s.get("summary"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                version: s
                    .get("version")
                    .and_then(Value::as_str)
                    .unwrap_or("1.0.0")
                    .to_owned(),
                source_label: s
                    .get("source")
                    .or_else(|| s.get("scope"))
                    .and_then(Value::as_str)
                    .unwrap_or("local")
                    .to_owned(),
                scope_workspace_id: s
                    .get("workspaceId")
                    .or_else(|| s.get("workspacePath"))
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                enabled: s.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                detail_markdown: s
                    .get("body")
                    .or_else(|| s.get("markdown"))
                    .or_else(|| s.get("whenToUse"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
            })
        })
        .collect()
}

/// Decodes `classic.mcp.listInstalled` + `listCapabilities` into [`McpServerRecord`]s
/// (aligned 1:1 with `crates/peer-store/src/mcp_registry.rs:to_renderer_view`).
pub fn decode_mcp_servers(installed_raw: &Value, caps_raw: Option<&Value>) -> Vec<McpServerRecord> {
    let arr = installed_raw
        .as_array()
        .or_else(|| installed_raw.get("items").and_then(Value::as_array))
        .or_else(|| installed_raw.get("servers").and_then(Value::as_array));
    let Some(items) = arr else {
        return Vec::new();
    };
    let cap_items = caps_raw.and_then(|v| {
        v.as_array()
            .or_else(|| v.get("items").and_then(Value::as_array))
            .or_else(|| v.get("capabilities").and_then(Value::as_array))
    });
    items
        .iter()
        .filter_map(|s| {
            let server_id = s
                .get("id")
                .or_else(|| s.get("mcpId"))
                .or_else(|| s.get("serverId"))
                .and_then(Value::as_str)?
                .to_owned();
            let name = s
                .get("displayName")
                .or_else(|| s.get("name"))
                .and_then(Value::as_str)
                .unwrap_or(&server_id)
                .to_owned();
            let mut tools = Vec::new();
            // Inline tools embedded by `to_renderer_view`.
            if let Some(inline_tools) = s.get("tools").and_then(Value::as_array) {
                for t in inline_tools {
                    if let Some(tname) = t
                        .get("name")
                        .or_else(|| t.get("toolName"))
                        .and_then(Value::as_str)
                    {
                        tools.push(McpProjectedTool {
                            name: tname.to_owned(),
                            description: t
                                .get("description")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned(),
                            visible: t.get("visible").and_then(Value::as_bool).unwrap_or(true),
                        });
                    }
                }
            }
            if let Some(caps) = cap_items {
                for cap in caps {
                    let matches_server = cap
                        .get("serverId")
                        .or_else(|| cap.get("mcpId"))
                        .and_then(Value::as_str)
                        .is_some_and(|sid| sid == server_id);
                    if matches_server {
                        let tname = cap
                            .get("toolName")
                            .or_else(|| cap.get("name"))
                            .and_then(Value::as_str)
                            .unwrap_or("tool")
                            .to_owned();
                        if !tools.iter().any(|existing| existing.name == tname) {
                            tools.push(McpProjectedTool {
                                name: tname,
                                description: cap
                                    .get("description")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_owned(),
                                visible: cap
                                    .get("visible")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(true),
                            });
                        }
                    }
                }
            }
            let auth_obj = s.get("auth");
            let auth_mode = auth_obj
                .and_then(|a| a.get("mode").and_then(Value::as_str))
                .or_else(|| s.get("authMode").and_then(Value::as_str))
                .unwrap_or("");
            let health_obj = s.get("health");
            let status_str = health_obj
                .and_then(|h| h.get("status").and_then(Value::as_str))
                .or_else(|| s.get("status").and_then(Value::as_str))
                .unwrap_or("unknown");
            let connected = s
                .get("connected")
                .and_then(Value::as_bool)
                .unwrap_or(matches!(status_str, "healthy" | "ready" | "connected"));
            Some(McpServerRecord {
                server_id,
                name,
                transport: s
                    .get("transport")
                    .and_then(Value::as_str)
                    .unwrap_or("stdio")
                    .to_owned(),
                endpoint_or_command: s
                    .get("urlPreview")
                    .or_else(|| s.get("commandPreview"))
                    .or_else(|| s.get("serverUrl"))
                    .or_else(|| s.get("url"))
                    .or_else(|| s.get("command"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                enabled: s.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                connected,
                requires_oauth: auth_mode.contains("oauth"),
                oauth_authorized: auth_obj
                    .and_then(|a| a.get("configured").and_then(Value::as_bool))
                    .or_else(|| s.get("oauthAuthorized").and_then(Value::as_bool))
                    .unwrap_or(false),
                last_status: health_obj
                    .and_then(|h| h.get("message").and_then(Value::as_str))
                    .filter(|m| !m.trim().is_empty())
                    .unwrap_or(status_str)
                    .to_owned(),
                projected_tools: tools,
            })
        })
        .collect()
}

//! RPC result records grouped by the owner of the underlying facts.
use crate::common::{BotProfileSummary, RuntimeBinding};
use crate::events::{TimeStamp, WireRevision};
use serde::{Deserialize, Serialize};
use serde_json::Number;
use std::collections::BTreeMap;

mod classic;
mod editor;
mod host;
mod project;
mod unify;
pub use classic::*;
pub use editor::*;
pub use host::*;
pub use project::*;
pub use unify::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceInfo {
    pub id: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub added_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
}

impl<'de> Deserialize<'de> for WorkspaceInfo {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Raw {
            #[serde(default, deserialize_with = "crate::lenient::opt_lenient_string")]
            id: Option<String>,
            #[serde(default, deserialize_with = "crate::lenient::opt_lenient_string")]
            workspace_id: Option<String>,
            #[serde(default, deserialize_with = "crate::lenient::opt_lenient_string")]
            path: Option<String>,
            #[serde(default, deserialize_with = "crate::lenient::opt_lenient_string")]
            name: Option<String>,
            #[serde(default, deserialize_with = "crate::lenient::lenient_timestamp_str")]
            added_at: Option<String>,
        }
        let raw = Raw::deserialize(deserializer)?;
        let id = raw
            .id
            .or_else(|| raw.workspace_id.clone())
            .unwrap_or_default();
        Ok(Self {
            id,
            path: raw.path.unwrap_or_default(),
            name: raw.name,
            added_at: raw.added_at,
            workspace_id: raw.workspace_id,
        })
    }
}

/// Accepts both integer `[249, 459]` and legacy float `[249.0, 459.0]` column widths (G7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct DesktopColumnWidths(pub [u16; 2]);

impl<'de> Deserialize<'de> for DesktopColumnWidths {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum WidthItem {
            Int(u16),
            Float(f64),
        }
        let [a, b]: [WidthItem; 2] = Deserialize::deserialize(deserializer)?;
        let conv = |item: WidthItem| -> Result<u16, D::Error> {
            match item {
                WidthItem::Int(v) => Ok(v),
                WidthItem::Float(f) if f.is_finite() => {
                    Ok(f.round().clamp(0.0, f64::from(u16::MAX)) as u16)
                }
                WidthItem::Float(_) => Err(serde::de::Error::custom("non-finite column width")),
            }
        };
        Ok(Self([conv(a)?, conv(b)?]))
    }
}

records! {
    WorkspaceListResult {workspaces:Vec<WorkspaceInfo>} [active_workspace:String]
    #[derive(PartialEq,Eq)] UserSettings {} [#[serde(deserialize_with = "crate::lenient::opt_lenient_bool")] ok:bool,#[serde(deserialize_with = "crate::lenient::opt_lenient_u64")] schema_version:u64,locale:String,appearance:AppearanceSetting,system_instructions:String,emergency_stop_hotkey:String,usage_currency:String,update_channel:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_bool")] update_auto_check:bool,local_access_level:String,reply_language:String,project_agent:ProjectSettings,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] workspaces:Vec<WorkspaceInfo>,active_workspace:String,#[serde(deserialize_with = "crate::lenient::opt_null_map")] shortcuts:BTreeMap<String,Shortcut>,git:crate::wire::GitDefaults,memory:crate::wire::Memory,updates:crate::wire::Updates,notifications:NotificationSettings,language:String,#[serde(deserialize_with = "crate::lenient::opt_null_vec_string")] desktop_roster_pins:Vec<String>,desktop_column_widths:DesktopColumnWidths]
    #[derive(PartialEq,Eq)] ProjectSettings {} [shell:String,enabled:crate::wire::LenientBool,#[serde(deserialize_with = "crate::lenient::opt_lenient_u64")] heartbeat_interval_ms:u64]
    #[derive(PartialEq,Eq)] NotificationSettings {} [#[serde(deserialize_with = "crate::lenient::opt_lenient_bool")] enabled:bool,#[serde(deserialize_with = "crate::lenient::opt_lenient_bool")] sound:bool,quiet_hours:QuietHours,#[serde(deserialize_with = "crate::lenient::opt_lenient_bool")] show_preview:bool]
    #[derive(PartialEq,Eq)] QuietHours {} [#[serde(deserialize_with = "crate::lenient::opt_lenient_bool")] enabled:bool,start:String,end:String]
    SessionLocale {session_id:String,locale:String} [status:String,access_level:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_u64")] capability_count:u64,#[serde(deserialize_with = "crate::lenient::opt_lenient_u64")] pending_review_count:u64,workspace_label:String]
    DeveloperDiagnostics {data_home:String,server_version:String,classic_core:CoreDiagnostics} []
    CoreDiagnostics {enabled:bool,active:bool} [daemon_enabled:bool,project_bot_host_active:bool,engine:String,transport:String,endpoint:String,status:CoreStatus]
    CoreStatus {ok:bool} [daemon:bool,#[serde(deserialize_with = "crate::lenient::opt_lenient_u64")] pid:u64,server_version:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_u64")] uptime_ms:u64,#[serde(deserialize_with = "crate::lenient::opt_lenient_u64")] connected_clients:u64,#[serde(deserialize_with = "crate::lenient::opt_lenient_u64")] initialized_clients:u64,transport:String,project_bot_host_enabled:bool,#[serde(deserialize_with = "crate::lenient::opt_null_vec_string")] owned_workspaces:Vec<String>]
    #[derive(PartialEq,Eq)] ShortcutObject {} [accelerator:String,key:String,keys:Vec<String>,enabled:bool,disabled:bool]
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum AppearanceSetting {
    Mode(String),
    Options(BTreeMap<String, crate::params::AppearancePreference>),
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum Shortcut {
    Key(String),
    Keys(Vec<String>),
    Disabled(bool),
    Object(ShortcutObject),
    Reset,
}

// Legacy array forms still occur in older local hosts.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WorkspaceDirectory {
    Current(WorkspaceListResult),
    Legacy(Vec<WorkspaceInfo>),
}
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum InstalledServers {
    Current(Vec<McpServer>),
    Legacy { servers: Vec<McpServer> },
}

// Dispatch directly on array/object. Untagged deserialization buffers the
// entire input and would lose the raw MCP schema token stream.
impl<'de> Deserialize<'de> for InstalledServers {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::{self, value::*};
        struct Servers;
        impl<'de> de::Visitor<'de> for Servers {
            type Value = InstalledServers;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("MCP server list or legacy envelope")
            }
            fn visit_seq<A: de::SeqAccess<'de>>(
                self,
                seq: A,
            ) -> Result<InstalledServers, A::Error> {
                Vec::deserialize(SeqAccessDeserializer::new(seq)).map(InstalledServers::Current)
            }
            fn visit_map<A: de::MapAccess<'de>>(
                self,
                map: A,
            ) -> Result<InstalledServers, A::Error> {
                #[derive(Deserialize)]
                struct Legacy {
                    servers: Vec<McpServer>,
                }
                let Legacy { servers } = Legacy::deserialize(MapAccessDeserializer::new(map))?;
                Ok(InstalledServers::Legacy { servers })
            }
        }
        deserializer.deserialize_any(Servers)
    }
}

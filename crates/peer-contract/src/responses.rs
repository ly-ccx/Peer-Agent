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

records! {
    #[derive(PartialEq,Eq)] WorkspaceInfo {id:String,path:String} [name:String,added_at:String,workspace_id:String]
    WorkspaceListResult {workspaces:Vec<WorkspaceInfo>} [active_workspace:String]
    #[derive(PartialEq,Eq)] UserSettings {} [ok:bool,schema_version:u64,locale:String,appearance:AppearanceSetting,system_instructions:String,emergency_stop_hotkey:String,usage_currency:String,update_channel:String,update_auto_check:bool,local_access_level:String,reply_language:String,project_agent:ProjectSettings,workspaces:Vec<WorkspaceInfo>,active_workspace:String,shortcuts:BTreeMap<String,Shortcut>,git:crate::wire::GitDefaults,memory:crate::wire::Memory,updates:crate::wire::Updates,notifications:NotificationSettings,language:String,desktop_roster_pins:Vec<String>,desktop_column_widths:[u16;2]]
    #[derive(PartialEq,Eq)] ProjectSettings {} [shell:String,enabled:bool,heartbeat_interval_ms:u64]
    #[derive(PartialEq,Eq)] NotificationSettings {} [enabled:bool,sound:bool,quiet_hours:QuietHours,show_preview:bool]
    #[derive(PartialEq,Eq)] QuietHours {} [enabled:bool,start:String,end:String]
    SessionLocale {session_id:String,locale:String} [status:String,access_level:String,capability_count:u64,pending_review_count:u64,workspace_label:String]
    DeveloperDiagnostics {data_home:String,server_version:String,classic_core:CoreDiagnostics} []
    CoreDiagnostics {enabled:bool,active:bool} [daemon_enabled:bool,project_bot_host_active:bool,engine:String,transport:String,endpoint:String,status:CoreStatus]
    CoreStatus {ok:bool} [daemon:bool,pid:u64,server_version:String,uptime_ms:u64,connected_clients:u64,initialized_clients:u64,transport:String,project_bot_host_enabled:bool,owned_workspaces:Vec<String>]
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

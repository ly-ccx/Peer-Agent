//! Read-only existing registry seam. No diagnostics/config writes or transport.
use crate::{StoreError, files};
use std::path::{Path, PathBuf};
/// Both MCP authorities bind an opaque revision to the exact bytes read.
pub(crate) fn read_mcp_file(
    path: &Path,
    domain: &'static str,
) -> Result<(String, Option<Vec<u8>>), StoreError> {
    crate::history::read_stable_snapshot(|| {
        let before = files::identity(path)?;
        #[cfg(feature = "test-fixtures")]
        if let Some(hook) = SAMPLE.with(|slot| slot.borrow_mut().take()) {
            hook(domain);
        }
        let raw = files::read(path, 1024 * 1024)?;
        if files::identity(path)? != before {
            return Err(StoreError::VersionChanged);
        }
        Ok((files::fingerprint(&[before]), raw))
    })
    .map_err(|error| error.log_storage_error(domain, "sample"))
}

#[cfg(feature = "test-fixtures")]
type Sample = Box<dyn FnOnce(&str)>;
#[cfg(feature = "test-fixtures")]
thread_local! { static SAMPLE: std::cell::RefCell<Option<Sample>> = Default::default(); }

pub struct McpRegistryStore {
    pub(crate) file: PathBuf,
}
pub struct McpRegistrySnapshot {
    pub source_revision: String,
    pub inventory: peer_protocol::McpInventory,
    servers: Vec<serde_json::Value>,
}
impl McpRegistrySnapshot {
    /// Redacted existing MCP-host Source observations; never transport config,
    /// credentialRef, command, headers, environment values or remote tool text.
    pub fn host_context_servers(&self) -> Vec<serde_json::Value> {
        self.servers.iter().map(|s| {
            let id=s["id"].as_str().or_else(||s["mcpId"].as_str()).unwrap_or("");
            let name=s["displayName"].as_str().filter(|v|!v.is_empty()).or_else(||s["name"].as_str()).unwrap_or(id);
            serde_json::json!({"id":id,"displayName":name,"enabled":s["enabled"]!=false,"transport":s["transport"].as_str().unwrap_or("streamable_http"),"toolsCount":s["tools"].as_array().map_or(0,Vec::len)})
        }).collect()
    }
    /// Host transport configuration only. Never return this to a renderer/model.
    pub fn server(&self, id: &str) -> Option<serde_json::Value> {
        self.servers
            .iter()
            .find(|v| v["id"].as_str().or_else(|| v["mcpId"].as_str()) == Some(id))
            .cloned()
    }
}
impl McpRegistryStore {
    #[cfg(feature = "test-fixtures")]
    pub fn fixture_on_next_authority_read(hook: impl FnOnce(&str) + 'static) {
        SAMPLE.with(|slot| slot.replace(Some(Box::new(hook))));
    }

    pub fn new(home: impl AsRef<Path>) -> Self {
        Self {
            file: home.as_ref().join("mcp-registry.json"),
        }
    }
    pub fn read(&self) -> Result<McpRegistrySnapshot, StoreError> {
        self.read_with_overrides(&[], &[])
    }

    pub fn read_with_overrides(
        &self,
        enabled_ids: &[String],
        disabled_ids: &[String],
    ) -> Result<McpRegistrySnapshot, StoreError> {
        let (source_revision, raw) = read_mcp_file(&self.file, "mcp_inventory")?;
        let mut value = match raw {
            None => serde_json::json!({"version":1,"servers":[]}),
            Some(bytes) => {
                peer_protocol::decode_json_bounded(
                    &bytes,
                    peer_protocol::JsonLimits {
                        bytes: 1024 * 1024,
                        nodes: 65536,
                        depth: 32,
                        string_bytes: 1024 * 1024,
                    },
                )
                .map_err(|_| StoreError::HistoryCorrupt)?
                .value
            }
        };
        if !enabled_ids.is_empty() || !disabled_ids.is_empty() {
            let apply = |servers: &mut [serde_json::Value]| {
                for server in servers {
                    let id = server["id"]
                        .as_str()
                        .or_else(|| server["mcpId"].as_str())
                        .unwrap_or("");
                    if id.is_empty() {
                        continue;
                    }
                    if disabled_ids.iter().any(|x| x == id) {
                        server["enabled"] = serde_json::json!(false);
                    } else if enabled_ids.iter().any(|x| x == id) {
                        server["enabled"] = serde_json::json!(true);
                    }
                }
            };
            if let Some(arr) = value.as_array_mut() {
                apply(arr);
            } else if let Some(arr) = value["servers"].as_array_mut() {
                apply(arr);
            }
        }
        let inventory = peer_protocol::project_mcp_inventory(&value)
            .map_err(|_| StoreError::McpInventoryInvalid)?;
        Ok(McpRegistrySnapshot {
            source_revision,
            inventory,
            servers: value
                .as_array()
                .or_else(|| value["servers"].as_array())
                .cloned()
                .unwrap_or_default(),
        })
    }
}

//! Runtime identities for the browser provider and its exact Vault scopes.
use serde::{Deserialize, Serialize};

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetKind {
    ManagedIsolated,
    EmbeddedWorkbench,
    ExplicitAttach,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserOriginScope {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub target_kind: TargetKind,
    pub profile_id: String,
}

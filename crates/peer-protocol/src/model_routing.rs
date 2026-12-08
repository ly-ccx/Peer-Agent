//! Optional engine-aware fields in the existing model-routing settings document.
use serde::{Deserialize, Serialize};

pub const PEER_ROUTING_RUNTIME: &str = "local:peer";

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoutingTargetBinding {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast_mode: Option<bool>,
}

impl RoutingTargetBinding {
    pub fn runtime_id(&self) -> &str {
        self.runtime_id.as_deref().unwrap_or(PEER_ROUTING_RUNTIME)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutingRuntimeModel {
    pub id: String,
    pub label: String,
    pub family: String,
    pub supports_vision: bool,
    pub reasoning_effort_levels: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_reasoning_effort: Option<String>,
}

//! Optional engine-aware fields in the existing model-routing settings document.
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const PEER_ROUTING_RUNTIME: &str = "local:peer";

/// Order known efforts by strength, then keep unknown efforts in first-seen order.
pub fn sort_reasoning_efforts(efforts: impl IntoIterator<Item = String>) -> Vec<String> {
    const ORDER: [&str; 9] = [
        "off", "none", "minimal", "low", "medium", "default", "high", "xhigh", "max",
    ];
    let mut seen = HashSet::new();
    let mut efforts: Vec<_> = efforts
        .into_iter()
        .filter(|effort| seen.insert(effort.clone()))
        .collect();
    efforts.sort_by_key(|effort| {
        ORDER
            .iter()
            .position(|level| level == effort)
            .unwrap_or(ORDER.len())
    });
    efforts
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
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
    #[serde(default)]
    pub supports_fast_mode: bool,
    pub id: String,
    pub label: String,
    pub family: String,
    pub supports_vision: bool,
    pub reasoning_effort_levels: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_reasoning_effort: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::sort_reasoning_efforts;

    #[test]
    fn effort_order_keeps_unknown_values_in_first_seen_order() {
        let declared = [
            "z-new", "max", "xhigh", "none", "low", "default", "high", "medium", "a-new", "off",
            "minimal", "medium", "z-new",
        ];
        assert_eq!(
            sort_reasoning_efforts(declared.map(str::to_owned)),
            [
                "off", "none", "minimal", "low", "medium", "default", "high", "xhigh", "max",
                "z-new", "a-new",
            ]
        );
    }
}

/// Seed for future Bots. Existing Bot and Run bindings are never overwritten.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewBotDefaults {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_target: Option<RoutingTargetBinding>,
    #[serde(default)]
    pub fallback_targets: Vec<RoutingTargetBinding>,
}

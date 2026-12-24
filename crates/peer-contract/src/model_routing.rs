use serde::{Deserialize, Serialize};
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutingRuntimeModel {
    #[serde(default, deserialize_with = "crate::lenient::lenient_bool")]
    pub supports_fast_mode: bool,
    #[serde(default, deserialize_with = "crate::lenient::null_string")]
    pub id: String,
    #[serde(default, deserialize_with = "crate::lenient::null_string")]
    pub label: String,
    #[serde(default, deserialize_with = "crate::lenient::null_string")]
    pub family: String,
    #[serde(default, deserialize_with = "crate::lenient::lenient_bool")]
    pub supports_vision: bool,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "crate::lenient::null_vec_string"
    )]
    pub reasoning_effort_levels: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_reasoning_effort: Option<String>,
}

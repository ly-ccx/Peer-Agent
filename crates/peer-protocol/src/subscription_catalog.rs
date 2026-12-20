//! Subscription discovery never transports credentials or arbitrary model templates.
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Request {
    pub id: String,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub invalidate: bool,
}
#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Model {
    pub id: String,
    pub label: String,
    pub supports_vision: bool,
    pub supports_reasoning: bool,
    pub reasoning_effort_values: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_default_effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_context_window: Option<u64>,
}
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Remote,
    Cache,
    Builtin,
}
#[derive(Clone, Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Response {
    pub success: bool,
    pub models: Vec<serde_json::Value>,
    pub source: Source,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fetched_at: Option<u64>,
    pub stale: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<&'static str>,
}

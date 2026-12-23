//! Per-registration roster. Descriptions are untrusted matching data.
use serde::{Deserialize, Serialize};
pub const EDIT_DISABLED: &str =
    "此 Bot 已关闭对话修改点名册。请在『机器人设置 → 大脑』中开启后再试。";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BotSubagentProfile {
    pub id: String,
    pub name: String,
    pub runtime_instance_id: String,
    pub model_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    pub description: String,
}
pub fn valid_id(id: &str) -> bool {
    id.len() <= 48
        && id.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}
pub fn valid_text(s: &str, max: usize) -> bool {
    !s.trim().is_empty()
        && s.chars().count() <= max
        && !s
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
}
impl BotSubagentProfile {
    pub fn valid(&self) -> bool {
        valid_id(&self.id)
            && valid_text(&self.name, 48)
            && valid_text(&self.description, 160)
            && valid_text(&self.runtime_instance_id, 64)
            && valid_text(&self.model_id, 256)
            && self
                .reasoning_effort
                .as_deref()
                .is_none_or(|s| valid_text(s, 256))
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
pub enum RosterEdit {
    Upsert { item: BotSubagentProfile },
    Remove { id: String },
    SetEditAllowed { allowed: bool },
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RosterPatch {
    pub registration_id: String,
    pub expected_revision: u64,
    pub operation_id: String,
    pub edit: RosterEdit,
}

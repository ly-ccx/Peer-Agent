use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "scope", rename_all = "snake_case", deny_unknown_fields)]
pub enum PromptSkillScope {
    Global,
    Workspace {
        #[serde(rename = "workspaceId")]
        workspace_id: String,
    },
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptSkillSource {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_chat_id: Option<String>,
    pub message_id: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SavePromptSkill {
    pub destination: PromptSkillScope,
    pub operation_id: String,
    pub name: String,
    pub description: String,
    pub prompt: String,
    pub source: PromptSkillSource,
}

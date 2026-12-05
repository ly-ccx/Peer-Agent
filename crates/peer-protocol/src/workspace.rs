use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BotTeam {
    pub id: String,
    pub title: String,
    pub collapsed: bool,
    pub member_bot_ids: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BotTeams {
    pub revision: u64,
    pub groups: Vec<BotTeam>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateBotTeams {
    pub expected_revision: u64,
    pub operation_id: String,
    pub groups: Vec<BotTeam>,
}

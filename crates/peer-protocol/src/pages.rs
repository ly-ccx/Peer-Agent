pub use peer_contract::pages::*;
use serde::{Deserialize, Serialize};
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreatePage {
    pub operation_id: String,
    pub title: String,
    pub format: PageFormat,
    pub content: String,
    pub owner_bot_id: Option<String>,
    pub group_chat_id: Option<String>,
    pub origin_ref: Option<PageOrigin>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PagePatch {
    pub title: Option<String>,
    pub format: Option<PageFormat>,
    pub content: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdatePage {
    pub operation_id: String,
    pub page_id: String,
    pub expected_revision: u64,
    pub patch: Option<PagePatch>,
    pub restore_revision: Option<u64>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ArchivePage {
    pub operation_id: String,
    pub page_id: String,
    pub expected_revision: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PinPage {
    pub operation_id: String,
    pub page_id: String,
    pub expected_revision: u64,
    pub group_chat_id: Option<String>,
    pub pinned: bool,
}

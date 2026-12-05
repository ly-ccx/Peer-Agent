use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageKind {
    MatterDossier,
    Document,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageFormat {
    Markdown,
    HtmlCanvas,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MatterRef {
    pub workspace_id: String,
    pub matter_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum PageOrigin {
    Matter {
        workspace_id: String,
        matter_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageRecord {
    pub id: String,
    pub kind: PageKind,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<PageFormat>,
    pub owner_bot_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_chat_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin_ref: Option<PageOrigin>,
    pub revision: u64,
    pub updated_at: String,
    pub pinned: bool,
    pub pin_revision: u64,
    pub archived: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verified_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waived_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deliverable_count: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageVersion {
    pub revision: u64,
    pub title: String,
    pub format: PageFormat,
    pub sha256: String,
    pub updated_at: String,
    pub archived: bool,
    pub restored_from: Option<u64>,
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageUpdateReason {
    Created,
    Updated,
    Restored,
    Archived,
    Pinned,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageUpdated {
    pub page_id: String,
    pub revision: u64,
    pub reason: PageUpdateReason,
}

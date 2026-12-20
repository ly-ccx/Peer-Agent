use serde::{Deserialize, Serialize};
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HandoffAction {
    MergeNow,
    MergeToBaseBranch,
    PublishBranchForPr,
    MarkAlreadyLanded,
    Defer,
    RecheckTarget,
    ResolveConflictInTask,
    HandleManually,
    DiscardChanges,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HandoffCardRequest {
    pub workspace_id: String,
    pub session_id: String,
    pub question_id: String,
    pub card_id: String,
    pub action: HandoffAction,
    pub operation_id: String,
    pub expected_target_branch: Option<String>,
    pub expected_target_tip: Option<String>,
    #[serde(default)]
    pub confirm_discard: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleanup_worktree: Option<bool>,
}

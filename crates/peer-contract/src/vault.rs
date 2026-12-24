use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct VaultTemplateSummary {
    pub id: String,
    pub title: String,
    pub revision: String,
    pub archived: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultGlobalRules {
    pub revision: String,
    pub content: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetVaultGlobalRules {
    pub operation_id: String,
    pub expected_revision: String,
    pub content: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SaveVaultTemplate {
    pub operation_id: String,
    pub template_id: Option<String>,
    pub expected_revision: Option<String>,
    pub title: String,
    pub content: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeleteVaultTemplate {
    pub operation_id: String,
    pub template_id: String,
    pub expected_revision: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct VaultTemplate {
    #[serde(flatten)]
    pub summary: VaultTemplateSummary,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum VaultBotScope {
    Global,
    Bot { bot_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VaultRepoIdentity {
    pub path: String,
    pub repository_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum VaultScopeConstraint {
    ExternalDirectoryV1 {
        path: String,
        volume: String,
        directory_id: String,
        parent_conversation_id: String,
        policy_revision: u64,
        workspace_identity: String,
    },
    BrowserOrigin(crate::browser::BrowserOriginScope),
    ExactPath {
        path: String,
    },
    Subtree {
        path: String,
    },
    RepoIdentity {
        repository: VaultRepoIdentity,
    },
    PageId {
        page_id: String,
    },
    StructuredCommand {
        repository: VaultRepoIdentity,
        command: String,
        argument_prefix: Vec<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VaultRuleDecision {
    AllowAlways,
    AskFirst,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum VaultRuleSource {
    LocalUser,
    Approval {
        approval_id: String,
    },
    ImagePermission {
        conversation_id: String,
        expires_at: i64,
        file_identity: VaultImageFileIdentity,
        #[serde(skip_serializing_if = "Option::is_none")]
        policy_revision: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VaultImageFileIdentity {
    pub dev: serde_json::Number,
    pub ino: serde_json::Number,
    pub size: serde_json::Number,
    pub mtime_ms: serde_json::Number,
    pub ctime_ms: serde_json::Number,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultApprovalRule {
    pub id: String,
    pub bot_scope: VaultBotScope,
    pub capability: String,
    pub scope_constraint: VaultScopeConstraint,
    pub decision: VaultRuleDecision,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_matched_at: Option<String>,
    pub match_count: u64,
    pub revision: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<String>,
    pub source: VaultRuleSource,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VaultRuleDraft {
    pub id: Option<String>,
    pub bot_scope: VaultBotScope,
    pub capability: String,
    pub scope_constraint: VaultScopeConstraint,
    pub decision: VaultRuleDecision,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpsertVaultRule {
    pub operation_id: String,
    pub expected_revision: Option<u64>,
    pub rule: VaultRuleDraft,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RevokeVaultRule {
    pub operation_id: String,
    pub rule_id: String,
    pub expected_revision: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotApprovalDecision {
    AllowOnce,
    AllowAlways,
    Deny,
}

/// Lenient read-side rule projections used by `vault.rules.list` so legacy or future
/// fields inside stored rules never break Settings hydration (G16). Write DTOs above
/// keep strict `deny_unknown_fields` validation unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum VaultBotScopeView {
    Global,
    Bot { bot_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultRepoIdentityView {
    pub path: String,
    pub repository_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultImageFileIdentityView {
    pub dev: serde_json::Number,
    pub ino: serde_json::Number,
    pub size: serde_json::Number,
    pub mtime_ms: serde_json::Number,
    pub ctime_ms: serde_json::Number,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum VaultScopeConstraintView {
    ExternalDirectoryV1 {
        path: String,
        volume: String,
        directory_id: String,
        parent_conversation_id: String,
        policy_revision: u64,
        workspace_identity: String,
    },
    BrowserOrigin(crate::browser::BrowserOriginScope),
    ExactPath {
        path: String,
    },
    Subtree {
        path: String,
    },
    RepoIdentity {
        repository: VaultRepoIdentityView,
    },
    PageId {
        page_id: String,
    },
    StructuredCommand {
        repository: VaultRepoIdentityView,
        command: String,
        argument_prefix: Vec<String>,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum VaultRuleSourceView {
    LocalUser,
    Approval {
        approval_id: String,
    },
    ImagePermission {
        conversation_id: String,
        expires_at: i64,
        file_identity: VaultImageFileIdentityView,
        #[serde(skip_serializing_if = "Option::is_none")]
        policy_revision: Option<String>,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultApprovalRuleView {
    pub id: String,
    pub bot_scope: VaultBotScopeView,
    pub capability: String,
    pub scope_constraint: VaultScopeConstraintView,
    pub decision: VaultRuleDecision,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_matched_at: Option<String>,
    pub match_count: u64,
    pub revision: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<String>,
    pub source: VaultRuleSourceView,
}

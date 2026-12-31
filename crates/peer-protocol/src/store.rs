use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalAccessLevel {
    AskBeforeLocal,
    SessionLocal,
    RestrictedLocal,
    FullLocal,
}

impl LocalAccessLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AskBeforeLocal => "ask_before_local",
            Self::SessionLocal => "session_local",
            Self::RestrictedLocal => "restricted_local",
            Self::FullLocal => "full_local",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BotAccessPolicy {
    pub workspace_id: String,
    pub conversation_id: String,
    pub revision: u64,
    pub access_level: LocalAccessLevel,
    pub updated_at: String,
    pub source: String,
}

/// A reference to the policy row present at dispatch. It does not contain
/// a tool grant, a session approval, credentials or remembered decisions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TaskPolicyRevision {
    pub policy: BotAccessPolicy,
    pub registration_id: Option<String>,
    pub authority_epoch: Option<String>,
}

/// Host-owned part of a Worker checkpoint. No dispatch request accepts it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TaskAccess {
    pub source: TaskPolicyRevision,
    pub plan_id: String,
    pub session_id: String,
    pub follow_up_epoch: u64,
    pub read_only: bool,
}
impl TaskAccess {
    pub fn matches(
        &self,
        workspace: &str,
        plan: &str,
        session: &str,
        epoch: u64,
        read_only: bool,
    ) -> bool {
        self.plan_id == plan
            && !plan.is_empty()
            && self.session_id == session
            && !session.is_empty()
            && self.source.policy.workspace_id == workspace
            && !workspace.is_empty()
            && self.follow_up_epoch == epoch
            && self.read_only == read_only
            && self.source.policy.revision > 0
    }
}

/// Persisted facts only. `requires_runtime_check` can never attest execution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PersistedHistory {
    pub conversation_id: String,
    pub content_revision: u64,
    pub messages: Vec<serde_json::Value>,
    pub excluded_from_message_id: Option<String>,
    pub requires_runtime_check: bool,
}

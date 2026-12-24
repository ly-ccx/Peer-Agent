use serde::{Deserialize, Serialize};

/// Opaque external vendor frames or user-defined MCP arguments only.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RawVendorPayload(pub Box<serde_json::value::RawValue>);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AttachmentByteSize(pub Option<u64>);
impl AttachmentByteSize {
    pub fn unknown(&self) -> bool {
        self.0.is_none()
    }
}
impl From<u64> for AttachmentByteSize {
    fn from(n: u64) -> Self {
        Self(Some(n))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityLifecycle {
    Queued,
    Running,
    Working,
    Active,
    InProgress,
    Waiting,
    Completed,
    Failed,
    Cancelled,
    #[default]
    #[serde(other)]
    Unknown,
}
impl From<&str> for EntityLifecycle {
    fn from(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "queued" => Self::Queued,
            "running" => Self::Running,
            "working" => Self::Working,
            "active" => Self::Active,
            "in_progress" => Self::InProgress,
            "blocked" | "needs_user" | "waiting" | "needs_you" => Self::Waiting,
            "completed" | "verified" | "done" => Self::Completed,
            "failed" | "error" => Self::Failed,
            "cancelled" | "canceled" => Self::Cancelled,
            _ => Self::Unknown,
        }
    }
}
impl EntityLifecycle {
    /// Only an executing attempt proves ownership. A matter or session status cannot.
    pub fn occupies_attempt_slot(self) -> Option<bool> {
        match self {
            Self::Running => Some(true),
            Self::Queued | Self::Completed | Self::Failed | Self::Cancelled => Some(false),
            _ => None,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AccountingMode {
    IncludesCache,
    #[default]
    ExcludesCache,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NormalizedTokenUsage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    #[serde(alias = "cachedInputTokens", alias = "cachedReadTokens")]
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    #[serde(default)]
    pub accounting_mode: AccountingMode,
}
impl NormalizedTokenUsage {
    pub fn uncached_input(self) -> Option<u64> {
        match self.accounting_mode {
            AccountingMode::IncludesCache => self
                .input_tokens?
                .checked_sub(self.cache_read_tokens?)?
                .checked_sub(self.cache_write_tokens.unwrap_or_default()),
            AccountingMode::ExcludesCache => self.input_tokens,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeIdentity {
    pub manifest_id: Option<String>,
    #[serde(alias = "runtimeKind")]
    pub kind: String,
    pub instance_id: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupChanged {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest_seq: Option<u64>,
    #[serde(alias = "groupId")]
    pub group_chat_id: String,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ExpectedRevision {
    #[default]
    #[serde(skip)]
    Omitted,
    Null,
    Revision(u64),
    #[serde(skip_serializing, deserialize_with = "crate::lenient::ignore")]
    Invalid,
}
impl ExpectedRevision {
    pub fn omitted(&self) -> bool {
        matches!(self, Self::Omitted)
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GroupBoundary {
    #[serde(alias = "groupId")]
    pub group_chat_id: String,
    pub operation_id: String,
    #[serde(default, skip_serializing_if = "ExpectedRevision::omitted")]
    pub expected_revision: ExpectedRevision,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectionDeltaNotification {
    pub workspace_id: String,
    #[serde(flatten)]
    pub projection: crate::projection::ReadProjectionV1Response,
    pub messages: Vec<crate::wire::Interaction>,
    /// Absolute display positions in the new page, parallel to each upsert list.
    #[serde(default)]
    pub positions: DeltaPositions,
}

#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeltaPositions {
    pub items: Vec<usize>,
    pub attempts: Vec<usize>,
    pub rail: Vec<usize>,
    pub actions: Vec<usize>,
}

/// Only an explicitly ordered replay may carry conversation rows and positions.
/// Snapshots retain the original strict 16-field schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ProjectionRead {
    Replay(ProjectionDeltaNotification),
    Snapshot(crate::projection::ReadProjectionV1Response),
    #[serde(skip_serializing, deserialize_with = "crate::lenient::ignore")]
    Invalid,
}

#[test]
fn polymorphic_shapes() {
    for raw in crate::lenient::SHAPES {
        assert!(
            serde_json::from_str::<ExpectedRevision>(raw).is_ok(),
            "ExpectedRevision {raw}"
        );
        assert!(
            serde_json::from_str::<ProjectionRead>(raw).is_ok(),
            "ProjectionRead {raw}"
        );
    }
}

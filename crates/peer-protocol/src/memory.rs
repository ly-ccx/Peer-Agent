//! ADR 140 memory identities and safe receipts shared by native and Desktop clients.
use serde::{Deserialize, Serialize, de};
use std::{collections::BTreeSet, fmt};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct MemoryScopeKey(String);

impl MemoryScopeKey {
    pub fn global() -> Self {
        Self("global".into())
    }

    pub fn project(workspace_id: &str) -> Result<Self, MemoryErrorCode> {
        if !valid_memory_id(workspace_id)
            || workspace_id.ends_with('.')
            || windows_reserved_name(workspace_id)
        {
            return Err(MemoryErrorCode::InvalidScope);
        }
        Ok(Self(format!("project:{workspace_id}")))
    }

    pub fn workspace_id(&self) -> Option<&str> {
        self.0.strip_prefix("project:")
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for MemoryScopeKey {
    type Error = MemoryErrorCode;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value == "global" {
            return Ok(Self(value));
        }
        Self::project(
            value
                .strip_prefix("project:")
                .ok_or(MemoryErrorCode::InvalidScope)?,
        )
    }
}

impl From<MemoryScopeKey> for String {
    fn from(value: MemoryScopeKey) -> Self {
        value.0
    }
}

pub fn valid_memory_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

pub fn windows_reserved_name(value: &str) -> bool {
    let stem = value
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct MemoryRevision(String);

impl MemoryRevision {
    pub fn from_bytes(bytes: &[u8]) -> Self {
        use sha2::{Digest, Sha256};
        Self(format!("{:x}", Sha256::digest(bytes)))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for MemoryRevision {
    type Error = MemoryErrorCode;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.len() == 64
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            Ok(Self(value))
        } else {
            Err(MemoryErrorCode::InvalidRevision)
        }
    }
}

impl From<MemoryRevision> for String {
    fn from(value: MemoryRevision) -> Self {
        value.0
    }
}

fn deserialize_id<'de, D: serde::Deserializer<'de>>(de: D) -> Result<String, D::Error> {
    let value = String::deserialize(de)?;
    valid_memory_id(&value)
        .then_some(value)
        .ok_or_else(|| de::Error::custom(MemoryErrorCode::InvalidId))
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MemoryRef {
    pub scope_key: MemoryScopeKey,
    #[serde(deserialize_with = "deserialize_id")]
    pub id: String,
    pub revision: MemoryRevision,
}

/// Local user intent. An interrupted purge can resume without a source
/// revision only after the permanent identity fence exists.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryPurgeCommand {
    #[serde(deserialize_with = "deserialize_id")]
    pub id: String,
    pub expected_revision: Option<MemoryRevision>,
    #[serde(default)]
    pub confirmed: bool,
}

macro_rules! memory_enum {
    ($name:ident { $($variant:ident => $value:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
        pub enum $name {
            $(#[serde(rename = $value)] $variant),+
        }
        impl $name {
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $value),+ }
            }
        }
    };
}

/// The host binds this value at ingestion. Unlabelled legacy rows are deliverable
/// to their conversation but cannot become memory collection material.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemorySourceOrigin {
    DirectUserChat,
    GroupChat,
    DaemonRoutine,
    MatterDelivery,
    ExternalToolOutput,
    InterBotMail,
    HostBroadcast,
    #[default]
    #[serde(other)]
    Unknown,
}

memory_enum!(MemoryKind {
    Fact => "fact", Decision => "decision", Procedure => "procedure",
    Responsibility => "responsibility", Preference => "preference",
    ProjectPreference => "project_preference", UserPreference => "user_preference",
    UserProfile => "user_profile", CrossProjectRule => "cross_project_rule",
});
memory_enum!(MemoryTrust {
    Stated => "stated", Verified => "verified", Inferred => "inferred",
});
memory_enum!(MemoryStatus {
    Active => "active", NeedsReverify => "needs_reverify", Conflicted => "conflicted",
    Quarantined => "quarantined", Archived => "archived",
});
memory_enum!(MemorySourceKind {
    Unknown => "unknown", UserMessageSpan => "user_message_span",
    LocalUserEdit => "local_user_edit", IndependentVerification => "independent_verification",
    WorkspaceFile => "workspace_file", Web => "web", Attachment => "attachment",
    Mcp => "mcp", Model => "model",
});
memory_enum!(MemoryMutationStatus {
    Prepared => "prepared", Committed => "committed", Conflict => "conflict", Blocked => "blocked",
});
memory_enum!(MemoryErrorCode {
    ParseWarning => "parse_warning", Quarantined => "quarantined",
    RevisionConflict => "revision_conflict", CommitUnknown => "commit_unknown",
    MemoryGovernanceUnavailable => "memory_governance_unavailable", InvalidScope => "invalid_scope",
    PathEscape => "path_escape", DuplicateId => "duplicate_id", MemoryDisabled => "memory_disabled",
    InvalidId => "invalid_id", InvalidRevision => "invalid_revision", NeedsReverify => "needs_reverify",
    NotEligible => "not_eligible", MissingId => "missing_id", NotFound => "not_found",
    Cancelled => "cancelled", Revoked => "revoked", Purged => "purged", StorageUnavailable => "storage_unavailable",
});

impl fmt::Display for MemoryErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::error::Error for MemoryErrorCode {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MemoryProvenance {
    pub source_kind: MemorySourceKind,
    pub sources: BTreeSet<String>,
    pub taint_set: BTreeSet<MemorySourceKind>,
    pub refs: BTreeSet<MemoryRef>,
}

impl Default for MemoryProvenance {
    fn default() -> Self {
        Self {
            source_kind: MemorySourceKind::Unknown,
            sources: BTreeSet::new(),
            taint_set: BTreeSet::from([MemorySourceKind::Unknown]),
            refs: BTreeSet::new(),
        }
    }
}

impl MemorySourceKind {
    pub fn is_untrusted(self) -> bool {
        matches!(
            self,
            Self::Unknown
                | Self::WorkspaceFile
                | Self::Web
                | Self::Attachment
                | Self::Mcp
                | Self::Model
        )
    }
}

impl MemoryProvenance {
    pub fn derived(source_kind: MemorySourceKind, inputs: &[Self]) -> Self {
        let mut result = Self {
            source_kind,
            sources: BTreeSet::new(),
            taint_set: BTreeSet::new(),
            refs: BTreeSet::new(),
        };
        if source_kind.is_untrusted() {
            result.taint_set.insert(source_kind);
        }
        for input in inputs {
            if input.source_kind.is_untrusted() {
                result.taint_set.insert(input.source_kind);
            }
            result.sources.extend(input.sources.iter().cloned());
            result.taint_set.extend(&input.taint_set);
            result.refs.extend(input.refs.iter().cloned());
        }
        result
    }

    pub fn is_untrusted(&self) -> bool {
        self.source_kind.is_untrusted() || self.taint_set.iter().any(|source| source.is_untrusted())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MemoryMutationReceipt {
    pub mutation_id: String,
    pub scope_key: MemoryScopeKey,
    #[serde(deserialize_with = "deserialize_id")]
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<MemoryRevision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_revision: Option<MemoryRevision>,
    pub status: MemoryMutationStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<MemoryErrorCode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MemoryHealth {
    pub scope_key: MemoryScopeKey,
    pub code: MemoryErrorCode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl MemoryKind {
    pub fn is_global(self) -> bool {
        matches!(
            self,
            Self::Preference | Self::UserPreference | Self::UserProfile | Self::CrossProjectRule
        )
    }
}

pub fn new_memory_id() -> String {
    ulid::Ulid::new().to_string()
}

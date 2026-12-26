//! ADR 182. References are opaque and meaningful only on the issuing connection.
//! No credential inputs, arbitrary patches or user-supplied identities.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Version {
    #[serde(rename = "v1")]
    V1,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DirectoryRead {
    pub version: Version,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    Rename,
    Address,
    EditChannel,
    ChangeModel,
    RemoveGroup,
    RemoveRow,
    AddModel,
    CopyRow,
    CopyNew,
    Create,
    Compensate,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Change {
    Rename {
        name: String,
    },
    Address {
        base_url: String,
    },
    EditChannel {
        name: String,
        base_url: String,
    },
    ChangeModel {
        model: String,
    },
    RemoveGroup {},
    RemoveRow {},
    AddModel {
        model: String,
    },
    CopyRow {
        destination: String,
    },
    CopyNew {
        name: String,
    },
    Create {
        name: String,
        channel_id: String,
        base_url: String,
        model: String,
    },
    Compensate {},
}
impl Change {
    pub fn action(&self) -> Action {
        match self {
            Self::Rename { .. } => Action::Rename,
            Self::Address { .. } => Action::Address,
            Self::EditChannel { .. } => Action::EditChannel,
            Self::ChangeModel { .. } => Action::ChangeModel,
            Self::RemoveGroup {} => Action::RemoveGroup,
            Self::RemoveRow {} => Action::RemoveRow,
            Self::AddModel { .. } => Action::AddModel,
            Self::CopyRow { .. } => Action::CopyRow,
            Self::CopyNew { .. } => Action::CopyNew,
            Self::Create { .. } => Action::Create,
            Self::Compensate {} => Action::Compensate,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct DirectoryMutation {
    pub version: Version,
    pub scope: String,
    pub operation: u32,
    pub target: String,
    pub change: Change,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Conditions {
    pub complete: Option<String>,
    pub rename: Option<String>,
    pub address: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct DirectoryRow {
    pub id: String,
    pub model: String,
    pub is_default: bool,
    pub conditions: Conditions,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct DirectoryGroup {
    pub id: String,
    pub name: String,
    pub channel_id: String,
    pub base_url: String,
    pub auth_method: String,
    pub conditions: Conditions,
    pub rows: Vec<DirectoryRow>,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Reason {
    Stale,
    Denied,
    Invalid,
    Unsupported,
    Busy,
    Cancelled,
    IsolationRequired,
    Sequence,
    Unavailable,
    CredentialsUnproven,
    Incomplete,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(
    tag = "access",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum DirectoryView {
    ReadOnly {
        version: Version,
        reason: Reason,
        groups: Vec<DirectoryGroup>,
    },
    Conditional {
        version: Version,
        scope: String,
        next_operation: u32,
        actions: Vec<Action>,
        create: String,
        groups: Vec<DirectoryGroup>,
    },
}
/// Only changed leaves advance. Absent conditions must never replace the
/// untouched draft's baseline with a newer sibling supplied by another writer.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Effects {
    pub group_id: String,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub changed: Vec<String>,
    pub defaults: Vec<String>,
    pub group: Option<DirectoryGroup>,
    pub compensation: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "status", rename_all = "camelCase", deny_unknown_fields)]
pub enum Outcome {
    Rejected { reason: Reason },
    Unchanged {},
    Committed { effects: Box<Effects> },
    Partial { reason: Reason },
    Unknown { reason: Reason },
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct DirectoryResult {
    pub version: Version,
    pub scope: String,
    pub operation: u32,
    pub target: String,
    pub action: Action,
    pub outcome: Outcome,
}

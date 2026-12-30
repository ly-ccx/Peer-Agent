//! Local acceptance only. Neither the legacy send nor an input receipt
//! negotiates this operation. A queue receipt conveys no dispatch authority.
use serde::{Deserialize, Serialize};

mod continuation;
mod desktop;
pub use continuation::*;
pub use desktop::*;

pub const MATTER_FOLLOWUP: &str = "deliveryReceipt.matterFollowup";
pub const MATTER_FOLLOWUP_READ: &str = "deliveryReceipt.matterFollowupRead";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FollowupKey {
    pub workspace_id: String,
    pub registration_id: String,
    pub logical_conversation_id: String,
    pub matter_id: String,
    pub run_id: String,
    pub session_id: String,
    pub epoch: String,
    pub operation_id: String,
}

fn digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}
fn token(s: &str) -> bool {
    !s.is_empty() && s.trim() == s && s.len() <= 512 && !s.chars().any(char::is_control)
}
fn positive(s: &str) -> bool {
    s.parse::<i64>().is_ok_and(|v| v > 0 && v.to_string() == s)
}
impl FollowupKey {
    pub fn valid(&self) -> bool {
        self.epoch == "0" && self.has_address()
    }
    fn has_address(&self) -> bool {
        [
            &self.workspace_id,
            &self.registration_id,
            &self.logical_conversation_id,
            &self.matter_id,
            &self.run_id,
            &self.session_id,
            &self.operation_id,
        ]
        .iter()
        .all(|s| token(s))
    }
}

/// A local owner call has no desktop binding. It can never supply a wire
/// submission. Client mount counters correlate replies, not permissions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "source",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum FollowupSender {
    LocalOwner {
        writer: String,
    },
    Desktop {
        client: String,
        connection: String,
        generation: String,
        attachment: String,
        access_revision: String,
        incarnation: String,
    },
}
impl FollowupSender {
    pub(super) fn valid(&self) -> bool {
        let counter = |s: &str| s.parse::<u64>().is_ok_and(|v| v.to_string() == s);
        match self {
            Self::LocalOwner { writer } => token(writer),
            Self::Desktop {
                client,
                connection,
                generation,
                attachment,
                access_revision,
                incarnation,
            } => {
                positive(client)
                    && positive(connection)
                    && positive(generation)
                    && positive(attachment)
                    && counter(access_revision)
                    && counter(incarnation)
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FollowupOrigin {
    pub key: FollowupKey,
    pub sender: FollowupSender,
    pub plan_id: String,
    pub attempt_id: String,
    pub execution_generation: String,
    pub conversation_id: String,
    pub matter_revision: String,
    pub brief_revision: String,
    pub checkpoint_version: String,
    pub input_instance: String,
    pub draft_revision: String,
    pub content_sha256: String,
}

impl FollowupOrigin {
    pub fn valid(&self) -> bool {
        self.key.valid()
            && self.sender.valid()
            && digest(&self.content_sha256)
            && [
                &self.plan_id,
                &self.attempt_id,
                &self.execution_generation,
                &self.conversation_id,
                &self.input_instance,
            ]
            .iter()
            .all(|s| token(s))
            && [
                &self.matter_revision,
                &self.brief_revision,
                &self.checkpoint_version,
                &self.draft_revision,
            ]
            .iter()
            .all(|s| positive(s))
    }
}

// Inline user-owned images only. No filesystem path or unauthenticated blob key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FollowupImage {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub source_kind: String,
    pub mime_type: String,
    pub size_bytes: u32,
    pub sha256: String,
    pub data_url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MatterFollowup {
    pub origin: FollowupOrigin,
    pub text: String,
    pub attachments: Vec<FollowupImage>,
}
impl MatterFollowup {
    pub fn valid(&self) -> bool {
        self.origin.valid() && FollowupImage::valid_message(&self.text, &self.attachments)
    }
}

/// Maximum UTF-8 size of a delivery body after JSON decoding.
pub const MAX_DELIVERY_BODY_BYTES: usize = 200_000;

impl FollowupImage {
    pub fn valid_message(text: &str, attachments: &[Self]) -> bool {
        text.len() <= MAX_DELIVERY_BODY_BYTES
            && !text.contains('\0')
            && (!text.trim().is_empty() || !attachments.is_empty())
            && attachments.len() <= 100
            && attachments.iter().enumerate().all(|(i, a)| {
                token(&a.id)
                    && token(&a.name)
                    && !a.name.contains(['/', '\\'])
                    && a.kind == "image"
                    && a.source_kind == "user_upload"
                    && a.size_bytes > 0
                    && digest(&a.sha256)
                    && matches!(a.mime_type.as_str(), "image/png" | "image/webp")
                    && a.data_url
                        .starts_with(&format!("data:{};base64,", a.mime_type))
                    && !attachments[..i].iter().any(|b| b.id == a.id)
            })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "stage",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum FollowupDecision {
    QueuedForNextTurn {
        delivery_id: String,
        version: String,
        seq: String,
        head_version: String,
        state_revision: String,
        queued: u32,
    },
    Refused {
        reason: String,
        head_version: String,
        state_revision: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FollowupReceipt {
    pub origin: FollowupOrigin,
    pub decision: FollowupDecision,
}
impl FollowupReceipt {
    pub fn matches(&self, key: &FollowupKey) -> bool {
        self.origin.valid() && &self.origin.key == key && self.decision.valid_for(&key.operation_id)
    }
}

impl FollowupDecision {
    pub fn valid_for(&self, operation_id: &str) -> bool {
        match self {
            FollowupDecision::QueuedForNextTurn {
                delivery_id,
                version,
                seq,
                head_version,
                state_revision,
                queued,
            } => {
                delivery_id == operation_id
                    && version == "1"
                    && positive(seq)
                    && positive(head_version)
                    && positive(state_revision)
                    && *queued > 0
            }
            FollowupDecision::Refused {
                reason,
                head_version,
                state_revision,
            } => reason == "effect_unknown" && positive(head_version) && positive(state_revision),
        }
    }
}

pub struct QueueMatterFollowup;
impl crate::RpcEndpoint for QueueMatterFollowup {
    const METHOD: &'static str = MATTER_FOLLOWUP;
    type Request = MatterFollowup;
    type Response = FollowupReceipt;
}

pub struct ReadMatterFollowup;
impl crate::RpcEndpoint for ReadMatterFollowup {
    const METHOD: &'static str = MATTER_FOLLOWUP_READ;
    type Request = FollowupKey;
    type Response = FollowupReceipt;
}

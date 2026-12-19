//! Typed business records carried inside the authenticated Noise channel.
use crate::{ApprovalDecision, ApprovalTicket, Error, HardwareKeyStore, LedgerSnapshot, Result};
pub use peer_protocol::runtime_harness::{
    ContextHandoffPack, LockedConversationRuntime, RuntimeKind,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RemoteErrorCode {
    ConversationRuntimeLocked,
    ApprovalStaleRevision,
    BiometricAttestationRequired,
    BiometricAttestationReplayed,
    DeviceRevoked,
    HostUnreachable,
    Conflict,
    InvalidInput,
    NotFound,
    Denied,
    OutcomeUnknown,
    CoreRejected,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Rejection {
    pub code: RemoteErrorCode,
    pub host_code: Option<String>,
    pub locked_instance_id: Option<String>,
    pub locked_kind: Option<RuntimeKind>,
}

impl From<RemoteErrorCode> for Rejection {
    fn from(code: RemoteErrorCode) -> Self {
        Self {
            code,
            host_code: None,
            locked_instance_id: None,
            locked_kind: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BotProjection {
    pub workspace_id: String,
    pub name: String,
    pub status: String,
    pub conversation_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationProjection {
    pub workspace_id: String,
    pub conversation_id: String,
    pub title: String,
    pub runtime_state: String,
    pub locked_runtime: Option<LockedConversationRuntime>,
    pub handoff_destination_id: Option<String>,
    pub active_turn_id: Option<String>,
    pub active_run_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MatterLink {
    pub title: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MatterProjection {
    pub workspace_id: String,
    pub matter_id: String,
    pub title: String,
    pub status: String,
    pub revision: u64,
    pub waiting_reason: Option<String>,
    pub blockers: Vec<String>,
    pub external_links: Vec<MatterLink>,
    pub active_session_id: Option<String>,
    pub active_attempt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_on: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_report_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presentation: Option<peer_protocol::projection::MatterPresentationV1>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApprovalProjection {
    pub workspace_id: String,
    pub approval_revision: String,
    pub ticket: ApprovalTicket,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeHealth {
    pub instance_id: String,
    pub manifest_id: String,
    pub kind: Option<RuntimeKind>,
    pub enabled: bool,
    pub busy_processes: u64,
    pub idle_processes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationMessage {
    pub conversation_id: String,
    pub created_at_ms: u64,
    pub message: crate::Message,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum D3Entity {
    Bot(BotProjection),
    Conversation(ConversationProjection),
    Message(ConversationMessage),
    Matter(MatterProjection),
    Approval(ApprovalProjection),
    Ledger(LedgerSnapshot),
    Runtime(RuntimeHealth),
}

impl D3Entity {
    pub fn key(&self) -> String {
        match self {
            Self::Bot(v) => format!("bot/{}", v.workspace_id),
            Self::Conversation(v) => format!("conversation/{}", v.conversation_id),
            Self::Message(v) => format!("message/{}/{}", v.conversation_id, v.message.message_id),
            Self::Matter(v) => format!("matter/{}/{}", v.workspace_id, v.matter_id),
            Self::Approval(v) => format!("approval/{}", v.ticket.approval_ticket_id),
            Self::Ledger(_) => "ledger".to_owned(),
            Self::Runtime(v) => format!("runtime/{}", v.instance_id),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct D3Snapshot {
    pub event_seq: u64,
    pub entities: Vec<D3Entity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "camelCase")]
pub enum D3Change {
    Upsert(Box<D3Entity>),
    Remove(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct D3Event {
    pub event_seq: u64,
    pub change: D3Change,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct D3Delta {
    pub since_event_seq: u64,
    pub event_seq: u64,
    pub events: Vec<D3Event>,
    pub more: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EngineSelection {
    pub kind: RuntimeKind,
    pub instance_id: String,
    pub model: Option<String>,
    pub effort: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SendMessage {
    pub client_mutation_id: Uuid,
    pub workspace_id: String,
    pub conversation_id: Option<String>,
    pub text: String,
    pub engine: Option<EngineSelection>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HandoffTarget {
    pub workspace_id: String,
    pub source_conversation_id: String,
    pub target_instance_id: String,
    pub target_model: Option<String>,
    pub target_effort: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HandoffCommit {
    pub target: HandoffTarget,
    pub source_revision: String,
    pub target_revision: u64,
    pub operation_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffAdmission {
    pub admitted: bool,
    pub revision: Option<u64>,
    pub code: Option<String>,
    pub diagnostic: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffPreviewReceipt {
    pub version: u32,
    pub source_revision: String,
    pub settled: bool,
    pub blockers: Vec<String>,
    pub byte_length: Option<u64>,
    pub truncated: bool,
    pub pack: Option<ContextHandoffPack>,
    pub target_admission: HandoffAdmission,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffCommitReceipt {
    pub version: u32,
    pub conversation_id: String,
    pub locked_runtime: LockedConversationRuntime,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseRuntimeReceipt {
    pub released_count: u64,
    pub skipped_busy_count: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeviceChannel {
    Lan,
    Direct,
    Relay,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairedDevice {
    pub device_id: String,
    pub device_name: String,
    pub paired_at_ms: u64,
    pub last_active_at_ms: u64,
    pub channel: Option<DeviceChannel>,
    pub active_connections: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevocationReceipt {
    pub device_id: String,
    pub revoked: bool,
    pub relay_cleanup_pending: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PushPlatform {
    Apns,
    Fcm,
    Direct,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PushSubscription {
    pub platform: PushPlatform,
    pub device_push_token: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PushEnvelope {
    pub event_seq: u64,
    pub encrypted_envelope: Vec<u8>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApprovalProof {
    pub nonce: Uuid,
    pub signature: Vec<u8>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResolveApproval {
    pub approval_ticket_id: String,
    pub approval_revision: String,
    pub param_hash: [u8; 32],
    pub decision: ApprovalDecision,
    pub biometric_attestation: Option<ApprovalProof>,
}

fn challenge(
    grant: &crate::DeviceGrant,
    request: &ResolveApproval,
    nonce: Uuid,
) -> Result<Vec<u8>> {
    crate::pairing::encode(&(
        "peer.approval-biometric.v2",
        grant.host_id(),
        grant.id(),
        grant.device_id(),
        &request.approval_ticket_id,
        &request.approval_revision,
        request.param_hash,
        request.decision,
        nonce,
    ))
}

pub async fn sign_approval_proof(
    grant: &crate::DeviceGrant,
    request: &ResolveApproval,
    hardware: &dyn HardwareKeyStore,
) -> Result<ApprovalProof> {
    let nonce = Uuid::new_v4();
    let challenge = challenge(grant, request, nonce)?;
    let signature = hardware.sign_with_biometrics(&challenge).await?;
    grant
        .biometric_key()
        .ok_or(Error::Authentication)?
        .verify(&challenge, &signature)?;
    Ok(ApprovalProof { nonce, signature })
}

pub fn verify_approval_proof(
    grant: &crate::DeviceGrant,
    request: &ResolveApproval,
) -> Result<Uuid> {
    let proof = request
        .biometric_attestation
        .as_ref()
        .ok_or(Error::Authentication)?;
    if proof.nonce.is_nil() {
        return Err(Error::Authentication);
    }
    let challenge = challenge(grant, request, proof.nonce)?;
    grant
        .biometric_key()
        .ok_or(Error::Authentication)?
        .verify(&challenge, &proof.signature)?;
    Ok(proof.nonce)
}

impl From<Error> for Rejection {
    fn from(error: Error) -> Self {
        match error {
            Error::Revoked => RemoteErrorCode::DeviceRevoked,
            Error::Conflict => RemoteErrorCode::Conflict,
            Error::Invalid => RemoteErrorCode::InvalidInput,
            _ => RemoteErrorCode::HostUnreachable,
        }
        .into()
    }
}

// Versioned separately from D3Entity so persisted journals and legacy peers
// never have to deserialize a new record on the old snapshot route.
pub use peer_protocol::projection::{
    AttentionFlag, AvailableAction, LocalizedText, MatterPresentationPhase, MatterPresentationTone,
    MatterPresentationV1, MatterProjectionV2,
    NeedsYouActionProjection as NeedsYouActionProjectionV2, PresentationActionKind,
    ReadProjectionV1Response as LogicalConversationProjectionV2,
    TurnAttemptProjection as TurnAttemptProjectionV2,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum LegacySource {
    Message {
        conversation_id: String,
        message_id: String,
    },
    Matter {
        matter_id: String,
    },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum LegacyAnchor {
    Timeline { seq: u64, anchor: String },
    Archive { matter_id: String },
    Matter { matter_id: String },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LegacyIdMapping {
    pub source: LegacySource,
    pub target: LegacyAnchor,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogicalSnapshotV2 {
    pub workspace_id: String,
    pub projection: LogicalConversationProjectionV2,
    pub legacy_map: Vec<LegacyIdMapping>,
}

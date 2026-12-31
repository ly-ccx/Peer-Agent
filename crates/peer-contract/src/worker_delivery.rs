//! Strongly typed wire contracts for ADR 175 worker follow-up delivery and
//! unified running-turn message queues (`MainChat`, `MatterRun`, `StandaloneWorker`).

use serde::{Deserialize, Serialize};

mod main_chat;
pub use main_chat::MainChatOriginal;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WorkerDeliveryTargetKind {
    #[default]
    MatterRun,
    StandaloneWorker,
    MainChat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WorkerDeliveryIntent {
    #[default]
    Followup,
    Steer,
    Amend,
    Supplement,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WorkerDeliveryEngineKind {
    #[default]
    Peer,
    Codex,
    ClaudeCode,
    Acp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WorkerDeliveryOutcomeKind {
    SteeredLive,
    QueuedTurnBoundary,
    #[default]
    QueuedForNextTurn,
    ResumedInPlace,
    ContinuedWithContextHandoff,
    Deduped,
    SessionSuperseded,
    EffectUnknownRequiresAck,
    OperationConflict,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WorkerQueueActionKind {
    #[default]
    SendNow,
    SendAll,
    Cancel,
    Edit,
    WithdrawToEdit,
    ResumeQueue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionSlotPhaseWire {
    #[default]
    Idle,
    Preparing,
    StreamingOrTools,
    AwaitingApproval,
    Stopping,
    RecoveryBlocked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum QueueDrainPolicyWire {
    #[default]
    Auto,
    PausedAfterStop,
    PausedAfterFailure,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundCoordSummaryWire {
    #[serde(default)]
    pub active_workers: u32,
    #[serde(default)]
    pub ready_wakes: u32,
    #[serde(default)]
    pub pending_user_gates: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct QueuedAttachmentMeta {
    pub id: String,
    pub name: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct WorkerSendRequest {
    pub workspace_id: String,
    pub target_kind: WorkerDeliveryTargetKind,
    pub target_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matter_id: Option<String>,
    pub operation_id: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent: Option<WorkerDeliveryIntent>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<QueuedAttachmentMeta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_epoch: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ack_unknown_risk: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupt_current: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct WorkerSendResponse {
    pub ok: bool,
    pub delivery_id: String,
    pub target_kind: WorkerDeliveryTargetKind,
    pub target_id: String,
    pub outcome: WorkerDeliveryOutcomeKind,
    pub target_epoch: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
    #[serde(default)]
    pub deduped: bool,
    #[serde(default)]
    pub queued_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct QueuedMessageItem {
    pub queue_id: String,
    pub target_kind: WorkerDeliveryTargetKind,
    pub target_id: String,
    pub seq: u64,
    pub priority_rank: i64,
    pub preview_text: String,
    pub full_text: String,
    pub attachment_count: u32,
    /// Present only on negotiated desktop main-chat rows with richer material.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main_original: Option<MainChatOriginal>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<QueuedAttachmentMeta>,
    pub created_at_ms: i64,
    pub can_steer_live: bool,
    pub supports_mid_turn_steer: bool,
    pub engine_kind: WorkerDeliveryEngineKind,
    pub status: String,
    pub version: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct QueueListRequest {
    pub workspace_id: String,
    pub target_kind: WorkerDeliveryTargetKind,
    pub target_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct QueueListResponse {
    pub ok: bool,
    pub workspace_id: String,
    pub target_kind: WorkerDeliveryTargetKind,
    pub target_id: String,
    pub engine_kind: WorkerDeliveryEngineKind,
    pub supports_mid_turn_steer: bool,
    pub can_steer_live: bool,
    pub head_state: String,
    pub current_epoch: u64,
    #[serde(default)]
    pub items: Vec<QueuedMessageItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot_phase: Option<ExecutionSlotPhaseWire>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_visible_text: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drain_policy: Option<QueueDrainPolicyWire>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drain_pause_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<BackgroundCoordSummaryWire>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct QueueActionRequest {
    pub workspace_id: String,
    pub target_kind: WorkerDeliveryTargetKind,
    pub target_id: String,
    pub action: WorkerQueueActionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_version: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupt_current: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct QueueActionResponse {
    pub ok: bool,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_mode: Option<WorkerDeliveryOutcomeKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored_text: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub restored_attachments: Vec<QueuedAttachmentMeta>,
    #[serde(default)]
    pub remaining_count: u32,
    #[serde(default)]
    pub items: Vec<QueuedMessageItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drain_policy: Option<QueueDrainPolicyWire>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct QueueDeltaNotification {
    pub workspace_id: String,
    pub target_kind: WorkerDeliveryTargetKind,
    pub target_id: String,
    pub engine_kind: WorkerDeliveryEngineKind,
    pub supports_mid_turn_steer: bool,
    pub can_steer_live: bool,
    pub head_state: String,
    pub current_epoch: u64,
    pub revision: u64,
    #[serde(default)]
    pub items: Vec<QueuedMessageItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot_phase: Option<ExecutionSlotPhaseWire>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_visible_text: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drain_policy: Option<QueueDrainPolicyWire>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drain_pause_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<BackgroundCoordSummaryWire>,
}

/// A user preference for the next Worker turn. The active turn keeps its
/// own RuntimeFrozenIdentity. The client cannot supply a new runtime binding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetWorkerEffortRequest {
    pub workspace_id: String,
    pub session_id: String,
    pub follow_up_epoch: u64,
    pub expected_key: String,
    pub expected_revision: u64,
    pub effort: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerEffortView {
    pub key: String,
    pub revision: u64,
    pub instance_id: String,
    pub model_id: String,
    pub current_effort: Option<String>,
    pub next_effort: Option<String>,
}

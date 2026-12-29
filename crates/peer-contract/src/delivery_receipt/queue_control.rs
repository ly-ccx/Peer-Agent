//! Isolated, explicitly negotiated tray operations. Never transport the
//! message a second time or infer a new row, turn, or editor from an old id.
use super::FollowupSender;
use crate::worker_delivery::{QueueDrainPolicyWire, WorkerDeliveryTargetKind};
use serde::{Deserialize, Serialize};

pub const QUEUE_CHANGE_READ: &str = "deliveryReceipt.queueChange";
pub const QUEUE_PRIORITIZE: &str = "deliveryReceipt.sendNow";
pub const QUEUE_REMOVE: &str = "deliveryReceipt.cancel";
pub const QUEUE_TAKE_BACK: &str = "deliveryReceipt.withdrawToEdit";
pub const QUEUE_CONTINUE: &str = "deliveryReceipt.resumeQueue";
pub const QUEUE_CHANGES: [&str; 4] = [
    QUEUE_PRIORITIZE,
    QUEUE_REMOVE,
    QUEUE_TAKE_BACK,
    QUEUE_CONTINUE,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TrayAction {
    SendNow,
    Cancel,
    WithdrawToEdit,
    ResumeQueue,
}

impl TrayAction {
    pub fn method(self) -> &'static str {
        match self {
            Self::SendNow => QUEUE_PRIORITIZE,
            Self::Cancel => QUEUE_REMOVE,
            Self::WithdrawToEdit => QUEUE_TAKE_BACK,
            Self::ResumeQueue => QUEUE_CONTINUE,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TrayKey {
    pub workspace_id: String,
    pub registration_id: String,
    pub logical_conversation_id: String,
    pub target_kind: WorkerDeliveryTargetKind,
    pub target_id: String,
    pub operation_id: String,
    pub action: TrayAction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TrayEditor {
    pub instance: String,
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TrayChange {
    pub key: TrayKey,
    pub sender: FollowupSender,
    pub epoch: u64,
    pub state_revision: u64,
    pub active_turn_id: Option<String>,
    pub drain_policy: QueueDrainPolicyWire,
    pub pause_reason: Option<String>,
    pub queue_id: String,
    pub version: u64,
    pub seq: u64,
    pub priority_rank: i64,
    pub content_sha256: String,
    pub editor: Option<TrayEditor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TrayReceipt {
    pub original: TrayChange,
    pub state_revision: u64,
    pub version: u64,
    pub priority_rank: i64,
    pub remaining: u32,
}

fn token(value: &str) -> bool {
    !value.is_empty()
        && value.trim() == value
        && value.len() <= 512
        && !value.chars().any(char::is_control)
}

impl TrayKey {
    pub fn valid(&self) -> bool {
        [
            &self.workspace_id,
            &self.registration_id,
            &self.logical_conversation_id,
            &self.target_id,
            &self.operation_id,
        ]
        .iter()
        .all(|v| token(v))
            && !self.logical_conversation_id.starts_with("bot:")
            && (self.target_kind != WorkerDeliveryTargetKind::MainChat
                || self.target_id == self.logical_conversation_id)
    }
}

impl TrayChange {
    pub fn valid(&self) -> bool {
        let bounded = |n: u64| n > 0 && n < i64::MAX as u64;
        self.key.valid()
            && matches!(&self.sender, FollowupSender::Desktop { .. })
            && self.sender.valid()
            && self.epoch < i64::MAX as u64
            && bounded(self.state_revision)
            && bounded(self.version)
            && bounded(self.seq)
            && self.priority_rank >= 0
            && token(&self.queue_id)
            && self.queue_id != self.key.operation_id
            && self.content_sha256.len() == 64
            && self
                .content_sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
            && self.active_turn_id.as_deref().is_none_or(token)
            && self.pause_reason.as_deref().is_none_or(token)
            && (self.key.action == TrayAction::WithdrawToEdit) == self.editor.is_some()
            && self.editor.as_ref().is_none_or(|e| token(&e.instance))
            && match self.key.action {
                TrayAction::SendNow => {
                    self.active_turn_id.is_some()
                        && self.drain_policy == QueueDrainPolicyWire::Auto
                        && self.pause_reason.is_none()
                }
                TrayAction::ResumeQueue => {
                    self.active_turn_id.is_none()
                        && self.key.target_kind == WorkerDeliveryTargetKind::MainChat
                        && matches!(
                            self.drain_policy,
                            QueueDrainPolicyWire::PausedAfterStop
                                | QueueDrainPolicyWire::PausedAfterFailure
                        )
                        && self.pause_reason.is_some()
                }
                _ => true,
            }
    }
}

impl TrayReceipt {
    pub fn matches(&self, key: &TrayKey) -> bool {
        let req = &self.original;
        req.valid()
            && &req.key == key
            && self.state_revision > req.state_revision
            && self.state_revision <= i64::MAX as u64
            && self.version == req.version + 1
            && match key.action {
                TrayAction::SendNow => {
                    self.priority_rank >= 1000
                        && self.priority_rank > req.priority_rank
                        && self.remaining > 0
                }
                _ => self.priority_rank == req.priority_rank,
            }
    }
}

macro_rules! endpoint {
    ($name:ident, $method:ident, $req:ty) => {
        pub struct $name;
        impl crate::RpcEndpoint for $name {
            const METHOD: &'static str = $method;
            type Request = $req;
            type Response = TrayReceipt;
        }
    };
}
endpoint!(ReadTrayChange, QUEUE_CHANGE_READ, TrayKey);
endpoint!(PrioritizeQueued, QUEUE_PRIORITIZE, TrayChange);
endpoint!(CancelQueued, QUEUE_REMOVE, TrayChange);
endpoint!(TakeBackQueued, QUEUE_TAKE_BACK, TrayChange);
endpoint!(ResumeQueued, QUEUE_CONTINUE, TrayChange);

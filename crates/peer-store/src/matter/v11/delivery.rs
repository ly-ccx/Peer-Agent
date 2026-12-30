//! Atomic worker delivery mailbox, queue controls, and `running <-> settled`
//! handoff transactions (ADR 175 §5–§7).

mod main_chat;
pub use main_chat::{
    DeliveryPayload, MainChatAdmissionOutcome, MainChatConflictKind, MainChatDirectOrTray,
    MainChatOrdinaryReceipt, admit_main_chat_in_tx,
};
pub(in crate::matter) use main_chat::{
    MainChatDecisionMode, check_erasure_fence, check_schema_and_v11_completeness, decide_and_apply,
    desktop_admission_in_tx,
    has_unclaimed_dual_retention,
};

use crate::matter::v10::{Error, Result, version};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub use peer_protocol::delivery_receipt::MAX_DELIVERY_BODY_BYTES;
pub const MAX_COALESCED_ATTACHMENTS: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryTargetKind {
    MatterRun,
    StandaloneWorker,
    MainChat,
}

impl DeliveryTargetKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MatterRun => "matter_run",
            Self::StandaloneWorker => "standalone_worker",
            Self::MainChat => "main_chat",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "matter_run" => Ok(Self::MatterRun),
            "standalone_worker" => Ok(Self::StandaloneWorker),
            "main_chat" => Ok(Self::MainChat),
            _ => Err(Error::Invalid),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliverySenderKind {
    ParentBot,
    User,
    System,
}

impl DeliverySenderKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ParentBot => "parent_bot",
            Self::User => "user",
            Self::System => "system",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "parent_bot" => Ok(Self::ParentBot),
            "user" => Ok(Self::User),
            "system" => Ok(Self::System),
            _ => Err(Error::Invalid),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryIntent {
    Followup,
    Steer,
    Amend,
    Supplement,
}

impl DeliveryIntent {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Followup => "followup",
            Self::Steer => "steer",
            Self::Amend => "amend",
            Self::Supplement => "supplement",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "followup" => Ok(Self::Followup),
            "steer" => Ok(Self::Steer),
            "amend" => Ok(Self::Amend),
            "supplement" => Ok(Self::Supplement),
            _ => Err(Error::Invalid),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryHeadState {
    Idle,
    Running,
    WaitingQuestion,
    Stopping,
    Settled,
    EffectUnknown,
    Superseded,
}

impl DeliveryHeadState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Running => "running",
            Self::WaitingQuestion => "waiting_question",
            Self::Stopping => "stopping",
            Self::Settled => "settled",
            Self::EffectUnknown => "effect_unknown",
            Self::Superseded => "superseded",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "idle" => Ok(Self::Idle),
            "running" => Ok(Self::Running),
            "waiting_question" => Ok(Self::WaitingQuestion),
            "stopping" => Ok(Self::Stopping),
            "settled" => Ok(Self::Settled),
            "effect_unknown" => Ok(Self::EffectUnknown),
            "superseded" => Ok(Self::Superseded),
            _ => Err(Error::Invalid),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryEngineKind {
    Peer,
    Codex,
    ClaudeCode,
    Acp,
}

impl DeliveryEngineKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Peer => "peer",
            Self::Codex => "codex",
            Self::ClaudeCode => "claude_code",
            Self::Acp => "acp",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "peer" => Ok(Self::Peer),
            "codex" => Ok(Self::Codex),
            "claude_code" | "claude-code" | "claude" => Ok(Self::ClaudeCode),
            "acp" => Ok(Self::Acp),
            _ => Err(Error::Invalid),
        }
    }

    pub fn default_mid_turn_steer(self) -> bool {
        matches!(self, Self::Peer | Self::Codex)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryMode {
    SteeredLive,
    QueuedTurnBoundary,
    QueuedForNextTurn,
    ResumedInPlace,
    ContinuedWithContextHandoff,
}

impl DeliveryMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SteeredLive => "steered_live",
            Self::QueuedTurnBoundary => "queued_turn_boundary",
            Self::QueuedForNextTurn => "queued_for_next_turn",
            Self::ResumedInPlace => "resumed_in_place",
            Self::ContinuedWithContextHandoff => "continued_with_context_handoff",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "steered_live" => Ok(Self::SteeredLive),
            "queued_turn_boundary" => Ok(Self::QueuedTurnBoundary),
            "queued_for_next_turn" => Ok(Self::QueuedForNextTurn),
            "resumed_in_place" => Ok(Self::ResumedInPlace),
            "continued_with_context_handoff" => Ok(Self::ContinuedWithContextHandoff),
            _ => Err(Error::Invalid),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryStatus {
    Queued,
    Claimed,
    SteeredLive,
    Delivered,
    Cancelled,
    Failed,
}

impl DeliveryStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Claimed => "claimed",
            Self::SteeredLive => "steered_live",
            Self::Delivered => "delivered",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "queued" => Ok(Self::Queued),
            "claimed" => Ok(Self::Claimed),
            "steered_live" => Ok(Self::SteeredLive),
            "delivered" => Ok(Self::Delivered),
            "cancelled" => Ok(Self::Cancelled),
            "failed" => Ok(Self::Failed),
            _ => Err(Error::Invalid),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerDeliveryHead {
    pub scope: String,
    pub target_kind: DeliveryTargetKind,
    pub target_id: String,
    pub matter_id: Option<String>,
    pub run_id: Option<String>,
    pub session_id: Option<String>,
    pub current_epoch: i64,
    pub state: DeliveryHeadState,
    pub engine_kind: DeliveryEngineKind,
    pub supports_mid_turn_steer: bool,
    pub active_turn_id: Option<String>,
    pub pending_approval: bool,
    pub next_seq: i64,
    pub superseded_by_run_id: Option<String>,
    pub version: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerDeliveryRow {
    pub delivery_id: String,
    pub scope: String,
    pub target_kind: DeliveryTargetKind,
    pub target_id: String,
    pub matter_id: Option<String>,
    pub run_id: Option<String>,
    pub seq: i64,
    pub priority_rank: i64,
    pub sender_kind: DeliverySenderKind,
    pub sender_ref: String,
    pub intent: DeliveryIntent,
    pub body_text: String,
    pub body_sha256: String,
    pub attachments_json: String,
    pub delivery_status: DeliveryStatus,
    pub delivery_mode: Option<DeliveryMode>,
    pub target_epoch: i64,
    pub acked_turn_id: Option<String>,
    pub coalesced_into_id: Option<String>,
    pub linked_event_id: Option<String>,
    pub ack_unknown_risk: bool,
    pub interrupt_requested: bool,
    pub claim_owner: Option<String>,
    pub claim_lease_until: Option<i64>,
    pub version: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerEpochResultRow {
    pub result_id: String,
    pub scope: String,
    pub matter_id: String,
    pub run_id: String,
    pub session_id: String,
    pub target_epoch: i64,
    pub triggered_by: String,
    pub source_delivery_ids_json: String,
    pub evidence_digest: String,
    pub execution_outcome: String,
    pub report_artifact_path: Option<String>,
    pub report_artifact_sha256: Option<String>,
    pub delivery_mode: DeliveryMode,
    pub parent_notified: bool,
    pub ended_at: i64,
}

#[derive(Clone, Debug)]
pub struct SyncHeadCmd {
    pub scope: String,
    pub target_kind: DeliveryTargetKind,
    pub target_id: String,
    pub matter_id: Option<String>,
    pub run_id: Option<String>,
    pub session_id: Option<String>,
    pub state: DeliveryHeadState,
    pub engine_kind: DeliveryEngineKind,
    pub supports_mid_turn_steer: bool,
    pub active_turn_id: Option<String>,
    pub pending_approval: bool,
    pub superseded_by_run_id: Option<String>,
    pub now_ms: i64,
}

#[derive(Clone, Debug)]
pub struct EnqueueDeliveryCmd {
    pub delivery_id: String,
    pub scope: String,
    pub target_kind: DeliveryTargetKind,
    pub target_id: String,
    pub matter_id: Option<String>,
    pub run_id: Option<String>,
    pub session_id: Option<String>,
    pub sender_kind: DeliverySenderKind,
    pub sender_ref: String,
    pub intent: DeliveryIntent,
    pub body_text: String,
    pub attachments_json: String,
    pub engine_kind: DeliveryEngineKind,
    pub supports_mid_turn_steer: bool,
    pub ack_unknown_risk: bool,
    pub interrupt_requested: bool,
    pub write_mode: bool,
    pub claim_owner: String,
    pub claim_ttl_ms: i64,
    pub now_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)]
pub enum EnqueueDeliveryOutcome {
    Deduped {
        row: WorkerDeliveryRow,
        head: WorkerDeliveryHead,
    },
    QueuedForNextTurn {
        row: WorkerDeliveryRow,
        head: WorkerDeliveryHead,
        reason: String,
    },
    QueuedTurnBoundary {
        row: WorkerDeliveryRow,
        head: WorkerDeliveryHead,
    },
    SteerLiveTicket {
        row: WorkerDeliveryRow,
        head: WorkerDeliveryHead,
        expected_turn_id: Option<String>,
    },
    ResumedInPlaceClaimed {
        row: WorkerDeliveryRow,
        head: WorkerDeliveryHead,
        new_epoch: i64,
        owner_reset_event_id: Option<String>,
    },
    SessionSuperseded {
        superseded_by_run_id: String,
    },
    EffectUnknownRequiresAck,
    OperationConflict,
}

#[derive(Clone, Debug)]
pub struct SettleOrContinueCmd {
    pub scope: String,
    pub target_kind: DeliveryTargetKind,
    pub target_id: String,
    pub claim_owner: String,
    pub claim_ttl_ms: i64,
    pub now_ms: i64,
    pub max_batch: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettleOrContinueOutcome {
    ContinueWithClaimed {
        head: WorkerDeliveryHead,
        claimed: Vec<WorkerDeliveryRow>,
    },
    Settled {
        head: WorkerDeliveryHead,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QueueActionKind {
    SendNow {
        delivery_id: String,
        expected_version: i64,
        interrupt_current: bool,
    },
    SendAll {
        coalesced_delivery_id: String,
        sender_ref: String,
        interrupt_current: bool,
    },
    Cancel {
        delivery_id: String,
        expected_version: i64,
    },
    Edit {
        delivery_id: String,
        expected_version: i64,
        new_body_text: String,
    },
    WithdrawToEdit {
        delivery_id: String,
        expected_version: i64,
    },
    ResumeQueue,
}

#[derive(Clone, Debug)]
pub struct QueueActionCmd {
    pub scope: String,
    pub target_kind: DeliveryTargetKind,
    pub target_id: String,
    pub claim_owner: String,
    pub claim_ttl_ms: i64,
    pub now_ms: i64,
    pub action: QueueActionKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)]
pub enum QueueActionOutcome {
    Applied {
        head: Option<WorkerDeliveryHead>,
        affected: Option<WorkerDeliveryRow>,
        steer_live_ticket: bool,
        expected_turn_id: Option<String>,
        interrupt_requested: bool,
        restored_text: Option<String>,
        restored_attachments_json: Option<String>,
        remaining_count: usize,
    },
    AlreadyDispatched {
        remaining_count: usize,
    },
    LimitExceeded {
        reason: String,
    },
    NotFound,
}

pub fn body_sha256_hex(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

fn read_head(row: &rusqlite::Row<'_>) -> rusqlite::Result<WorkerDeliveryHead> {
    let target_kind_raw: String = row.get(1)?;
    let state_raw: String = row.get(7)?;
    let engine_raw: String = row.get(8)?;
    Ok(WorkerDeliveryHead {
        scope: row.get(0)?,
        target_kind: DeliveryTargetKind::parse(&target_kind_raw)
            .map_err(|_| rusqlite::Error::InvalidQuery)?,
        target_id: row.get(2)?,
        matter_id: row.get(3)?,
        run_id: row.get(4)?,
        session_id: row.get(5)?,
        current_epoch: row.get(6)?,
        state: DeliveryHeadState::parse(&state_raw).map_err(|_| rusqlite::Error::InvalidQuery)?,
        engine_kind: DeliveryEngineKind::parse(&engine_raw)
            .map_err(|_| rusqlite::Error::InvalidQuery)?,
        supports_mid_turn_steer: row.get::<_, i64>(9)? != 0,
        active_turn_id: row.get(10)?,
        pending_approval: row.get::<_, i64>(11)? != 0,
        next_seq: row.get(12)?,
        superseded_by_run_id: row.get(13)?,
        version: row.get(14)?,
        updated_at: row.get(15)?,
    })
}

fn read_delivery(row: &rusqlite::Row<'_>) -> rusqlite::Result<WorkerDeliveryRow> {
    let target_kind_raw: String = row.get(2)?;
    let sender_kind_raw: String = row.get(8)?;
    let intent_raw: String = row.get(10)?;
    let status_raw: String = row.get(14)?;
    let mode_raw: Option<String> = row.get(15)?;
    Ok(WorkerDeliveryRow {
        delivery_id: row.get(0)?,
        scope: row.get(1)?,
        target_kind: DeliveryTargetKind::parse(&target_kind_raw)
            .map_err(|_| rusqlite::Error::InvalidQuery)?,
        target_id: row.get(3)?,
        matter_id: row.get(4)?,
        run_id: row.get(5)?,
        seq: row.get(6)?,
        priority_rank: row.get(7)?,
        sender_kind: DeliverySenderKind::parse(&sender_kind_raw)
            .map_err(|_| rusqlite::Error::InvalidQuery)?,
        sender_ref: row.get(9)?,
        intent: DeliveryIntent::parse(&intent_raw).map_err(|_| rusqlite::Error::InvalidQuery)?,
        body_text: row.get(11)?,
        body_sha256: row.get(12)?,
        attachments_json: row.get(13)?,
        delivery_status: DeliveryStatus::parse(&status_raw)
            .map_err(|_| rusqlite::Error::InvalidQuery)?,
        delivery_mode: match mode_raw {
            Some(ref m) => Some(DeliveryMode::parse(m).map_err(|_| rusqlite::Error::InvalidQuery)?),
            None => None,
        },
        target_epoch: row.get(16)?,
        acked_turn_id: row.get(17)?,
        coalesced_into_id: row.get(18)?,
        linked_event_id: row.get(19)?,
        ack_unknown_risk: row.get::<_, i64>(20)? != 0,
        interrupt_requested: row.get::<_, i64>(21)? != 0,
        claim_owner: row.get(22)?,
        claim_lease_until: row.get(23)?,
        version: row.get(24)?,
        created_at: row.get(25)?,
        updated_at: row.get(26)?,
    })
}

fn read_epoch_result(row: &rusqlite::Row<'_>) -> rusqlite::Result<WorkerEpochResultRow> {
    let mode_raw: String = row.get(12)?;
    Ok(WorkerEpochResultRow {
        result_id: row.get(0)?,
        scope: row.get(1)?,
        matter_id: row.get(2)?,
        run_id: row.get(3)?,
        session_id: row.get(4)?,
        target_epoch: row.get(5)?,
        triggered_by: row.get(6)?,
        source_delivery_ids_json: row.get(7)?,
        evidence_digest: row.get(8)?,
        execution_outcome: row.get(9)?,
        report_artifact_path: row.get(10)?,
        report_artifact_sha256: row.get(11)?,
        delivery_mode: DeliveryMode::parse(&mode_raw).map_err(|_| rusqlite::Error::InvalidQuery)?,
        parent_notified: row.get::<_, i64>(13)? != 0,
        ended_at: row.get(14)?,
    })
}

const HEAD_COLS: &str = "scope, target_kind, target_id, matter_id, run_id, session_id, current_epoch, state, engine_kind, supports_mid_turn_steer, active_turn_id, pending_approval, next_seq, superseded_by_run_id, version, updated_at";
const DELIVERY_COLS: &str = "delivery_id, scope, target_kind, target_id, matter_id, run_id, seq, priority_rank, sender_kind, sender_ref, intent, body_text, body_sha256, attachments_json, delivery_status, delivery_mode, target_epoch, acked_turn_id, coalesced_into_id, linked_event_id, ack_unknown_risk, interrupt_requested, claim_owner, claim_lease_until, version, created_at, updated_at";

pub fn get_delivery_head(
    db: &Connection,
    scope: &str,
    target_kind: DeliveryTargetKind,
    target_id: &str,
) -> Result<Option<WorkerDeliveryHead>> {
    version(db)?;
    if !super::has_v11_schema(db)? {
        return Ok(None);
    }
    let sql = format!(
        "SELECT {HEAD_COLS} FROM worker_delivery_heads WHERE scope=?1 AND target_kind=?2 AND target_id=?3"
    );
    Ok(db
        .query_row(
            &sql,
            params![scope, target_kind.as_str(), target_id],
            read_head,
        )
        .optional()?)
}

pub fn get_delivery_by_id(db: &Connection, delivery_id: &str) -> Result<Option<WorkerDeliveryRow>> {
    version(db)?;
    if !super::has_v11_schema(db)? {
        return Ok(None);
    }
    let sql = format!("SELECT {DELIVERY_COLS} FROM worker_deliveries WHERE delivery_id=?1");
    Ok(db
        .query_row(&sql, [delivery_id], read_delivery)
        .optional()?)
}

/// Returns `true` when the workspace's hosting Bot foreground conversation has an
/// active, un-superseded foreground attempt (`preparing`, `running`, `parked`,
/// or `suspended`). Background child coordination (`waiting_children`) is strictly
/// orthogonal and NEVER marks the foreground slot busy (ADR 176 §3.1 / INV-17).
pub fn has_active_foreground_attempt(
    db: &Connection,
    workspace_id: &str,
    logical_conversation_id: Option<&str>,
) -> Result<bool> {
    if workspace_id.is_empty() {
        return Ok(false);
    }
    let exists: i64 = db.query_row(
        "SELECT EXISTS(
             SELECT 1
             FROM turn_attempts ta
             JOIN logical_conversations lc ON lc.logical_conversation_id = ta.logical_conversation_id
             WHERE lc.workspace_id = ?1
               AND (?2 IS NULL
                    OR ?2 = ?1
                    OR ta.logical_conversation_id = ?2
                    OR EXISTS(
                        SELECT 1 FROM conversation_segments cs
                        WHERE cs.logical_conversation_id = ta.logical_conversation_id
                          AND cs.legacy_conversation_id = ?2
                    ))
               AND ta.attempt_kind = 'foreground'
               AND ta.superseded_by_attempt_id IS NULL
               AND ta.state IN ('preparing', 'running', 'parked', 'suspended')
         )",
        params![workspace_id, logical_conversation_id],
        |r| r.get(0),
    )?;
    Ok(exists != 0)
}

/// Atomically checks inside the single-writer transaction whether MainChat has an
/// active foreground turn (persisted slot phase, active foreground `turn_attempts`,
/// in-memory hint, OR an existing non-empty queue such as `PausedAfterStop`).
/// When active or queue non-empty, ensures the message enters `worker_deliveries`
/// (`QueuedForNextTurn` / `Deduped`) so `project.bot.submitInput` never creates
/// premature `排队中` bubbles or leapfrogs paused queued items.
/// Returns `Ok(None)` when MainChat is genuinely idle with an empty queue.
pub(crate) fn admit_main_chat_delivery(
    db: &Connection,
    cmd: &EnqueueDeliveryCmd,
    active: bool,
) -> Result<EnqueueDeliveryOutcome> {
    let outcome = decide_and_apply(
        db,
        MainChatDecisionMode::TrayOrClaimIdle {
            cmd,
            hint_active_in_memory: active,
        },
    )?;
    match outcome {
        MainChatAdmissionOutcome::QueuedTray { outcome, .. } => Ok(*outcome),
        MainChatAdmissionOutcome::ClaimedDirect { row, head, .. } => {
            Ok(EnqueueDeliveryOutcome::ResumedInPlaceClaimed {
                new_epoch: head.current_epoch,
                row: *row,
                head: *head,
                owner_reset_event_id: None,
            })
        }
        MainChatAdmissionOutcome::ReplayedTray { row, head } => {
            Ok(EnqueueDeliveryOutcome::Deduped {
                row: *row,
                head: *head,
            })
        }
        MainChatAdmissionOutcome::ReplayedOrdinary(receipt) => {
            if let Some(row) = receipt.legal_delivery {
                let head = get_delivery_head(
                    db,
                    &row.scope,
                    DeliveryTargetKind::MainChat,
                    &row.target_id,
                )?
                .ok_or(Error::Corrupt)?;
                Ok(EnqueueDeliveryOutcome::Deduped { row, head })
            } else {
                Err(Error::Replay(receipt.attempt_id))
            }
        }
        MainChatAdmissionOutcome::Blocked { .. } => {
            Ok(EnqueueDeliveryOutcome::EffectUnknownRequiresAck)
        }
        MainChatAdmissionOutcome::Conflict(_) | MainChatAdmissionOutcome::RejectedBusyPayload => {
            Ok(EnqueueDeliveryOutcome::OperationConflict)
        }
        MainChatAdmissionOutcome::AdmittedDirect { .. }
        | MainChatAdmissionOutcome::HandedOffClaim { .. }
        | MainChatAdmissionOutcome::IdleDirectEligible { .. } => Err(Error::Conflict),
    }
}

pub fn enqueue_main_chat_if_active(
    db: &Connection,
    cmd: &EnqueueDeliveryCmd,
    logical_conversation_id: Option<&str>,
    hint_active_in_memory: bool,
) -> Result<Option<EnqueueDeliveryOutcome>> {
    let outcome = decide_and_apply(
        db,
        MainChatDecisionMode::TrayIfActiveOrEnqueue {
            cmd,
            logical_hint: logical_conversation_id,
            hint_active_in_memory,
            require_idle: false,
        },
    )?;
    match outcome {
        MainChatAdmissionOutcome::IdleDirectEligible { .. } => Ok(None),
        MainChatAdmissionOutcome::QueuedTray { outcome, .. } => Ok(Some(*outcome)),
        MainChatAdmissionOutcome::ReplayedTray { row, head } => {
            Ok(Some(EnqueueDeliveryOutcome::Deduped {
                row: *row,
                head: *head,
            }))
        }
        MainChatAdmissionOutcome::ReplayedOrdinary(receipt) => {
            if let Some(row) = receipt.legal_delivery {
                let head = get_delivery_head(
                    db,
                    &row.scope,
                    DeliveryTargetKind::MainChat,
                    &row.target_id,
                )?
                .ok_or(Error::Corrupt)?;
                Ok(Some(EnqueueDeliveryOutcome::Deduped { row, head }))
            } else {
                Err(Error::Replay(receipt.attempt_id))
            }
        }
        MainChatAdmissionOutcome::Blocked { .. } => {
            Ok(Some(EnqueueDeliveryOutcome::EffectUnknownRequiresAck))
        }
        MainChatAdmissionOutcome::Conflict(_) | MainChatAdmissionOutcome::RejectedBusyPayload => {
            Ok(Some(EnqueueDeliveryOutcome::OperationConflict))
        }
        MainChatAdmissionOutcome::AdmittedDirect { .. }
        | MainChatAdmissionOutcome::ClaimedDirect { .. }
        | MainChatAdmissionOutcome::HandedOffClaim { .. } => Err(Error::Conflict),
    }
}

/// Upsert or update a delivery head's live execution state (engine, active turn,
/// approval status, running/idle/superseded transitions).
pub fn sync_delivery_head(db: &Connection, cmd: &SyncHeadCmd) -> Result<WorkerDeliveryHead> {
    if cmd.scope.is_empty() || cmd.target_id.is_empty() {
        return Err(Error::Invalid);
    }
    let (matter_id, run_id) = match cmd.target_kind {
        DeliveryTargetKind::MatterRun => {
            let mid = cmd.matter_id.as_deref().ok_or(Error::Invalid)?;
            let rid = cmd.run_id.as_deref().unwrap_or(cmd.target_id.as_str());
            (Some(mid), Some(rid))
        }
        DeliveryTargetKind::StandaloneWorker | DeliveryTargetKind::MainChat => {
            (None, cmd.run_id.as_deref())
        }
    };
    let existing = get_delivery_head(db, &cmd.scope, cmd.target_kind, &cmd.target_id)?;
    if existing.is_some() {
        db.execute(
            "UPDATE worker_delivery_heads
             SET matter_id=?4, run_id=?5, session_id=COALESCE(?6, session_id),
                 state=?7, engine_kind=?8, supports_mid_turn_steer=?9,
                 active_turn_id=?10, pending_approval=?11,
                 superseded_by_run_id=COALESCE(?12, superseded_by_run_id),
                 version=version+1, updated_at=?13
             WHERE scope=?1 AND target_kind=?2 AND target_id=?3",
            params![
                cmd.scope,
                cmd.target_kind.as_str(),
                cmd.target_id,
                matter_id,
                run_id,
                cmd.session_id,
                cmd.state.as_str(),
                cmd.engine_kind.as_str(),
                i64::from(cmd.supports_mid_turn_steer),
                cmd.active_turn_id,
                i64::from(cmd.pending_approval),
                cmd.superseded_by_run_id,
                cmd.now_ms,
            ],
        )?;
    } else {
        db.execute(
            "INSERT INTO worker_delivery_heads(
                scope, target_kind, target_id, matter_id, run_id, session_id,
                current_epoch, state, engine_kind, supports_mid_turn_steer,
                active_turn_id, pending_approval, next_seq, superseded_by_run_id,
                version, updated_at
             ) VALUES(?1,?2,?3,?4,?5,?6,0,?7,?8,?9,?10,?11,1,?12,1,?13)",
            params![
                cmd.scope,
                cmd.target_kind.as_str(),
                cmd.target_id,
                matter_id,
                run_id,
                cmd.session_id,
                cmd.state.as_str(),
                cmd.engine_kind.as_str(),
                i64::from(cmd.supports_mid_turn_steer),
                cmd.active_turn_id,
                i64::from(cmd.pending_approval),
                cmd.superseded_by_run_id,
                cmd.now_ms,
            ],
        )?;
    }
    get_delivery_head(db, &cmd.scope, cmd.target_kind, &cmd.target_id)?.ok_or(Error::Conflict)
}

fn validate_attachments_array(raw: &str) -> Result<Vec<Value>> {
    let parsed: Value = serde_json::from_str(raw)?;
    let arr = parsed.as_array().ok_or(Error::Invalid)?;
    if arr.len() > MAX_COALESCED_ATTACHMENTS {
        return Err(Error::Invalid);
    }
    Ok(arr.clone())
}

#[allow(clippy::too_many_arguments)]
pub(in crate::matter) fn record_user_matter_followup_and_reset_retries(
    db: &Connection,
    scope: &str,
    matter_id: &str,
    run_id: &str,
    delivery_id: &str,
    sender_ref: &str,
    body_text: &str,
    now_ms: i64,
) -> Result<Option<String>> {
    let exists_matter: Option<i64> = db
        .query_row(
            "SELECT revision FROM matters WHERE scope=?1 AND matter_id=?2",
            params![scope, matter_id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(matter_revision) = exists_matter else {
        return Ok(None);
    };
    let next_event_seq: i64 = db.query_row(
        "SELECT COALESCE(MAX(seq), 0) + 1 FROM matter_events WHERE matter_id=?1",
        [matter_id],
        |r| r.get(0),
    )?;
    let event_id = format!("evt_uf_{delivery_id}");
    let preview: String = body_text.chars().take(160).collect();
    let payload = json!({
        "eventSubtype": "user_to_worker_followup",
        "deliveryId": delivery_id,
        "runId": run_id,
        "textPreview": preview,
    })
    .to_string();
    let stamp = crate::lease::stamp(now_ms).map_err(|_| Error::Invalid)?;
    db.execute(
        "INSERT INTO matter_events(
            matter_id, seq, event_id, kind, author_role, author_id, run_id,
            reply_to_event_id, blocking, body, payload_json, created_at
         ) VALUES(?1,?2,?3,'owner_reply','owner',?4,?5,NULL,0,?6,?7,?8)",
        params![
            matter_id,
            next_event_seq,
            event_id,
            sender_ref,
            run_id,
            body_text,
            payload,
            stamp,
        ],
    )?;
    // ADR 163 r38 (#705) & ADR 175 §6: host-verified `user -> matter_run` direct
    // follow-up resets `retry_total` and `retry_idle`, records `owner_retry_resets`,
    // and clears any open `autonomous_retry_limit` gate inside the same transaction.
    let updated = db.execute(
        "UPDATE matters
         SET retry_total=0, retry_idle=0, revision=revision+1, changed_at=?3
         WHERE scope=?1 AND matter_id=?2 AND revision=?4",
        params![scope, matter_id, now_ms, matter_revision],
    )?;
    if updated == 1 {
        db.execute(
            "INSERT OR IGNORE INTO owner_retry_resets(event_id, matter_id, revision) VALUES(?1,?2,?3)",
            params![event_id, matter_id, matter_revision],
        )?;
        db.execute(
            "UPDATE decision_gates
             SET status='answered', answers_json=json_array(?1), version=version+1, updated_at=?2
             WHERE matter_id=?3 AND status='open' AND context_md='autonomous_retry_limit'",
            params![event_id, now_ms, matter_id],
        )?;
    }
    Ok(Some(event_id))
}

/// Core ADR 175 atomic delivery entry point. Must be invoked inside a single
/// `BEGIN IMMEDIATE` SQLite transaction (e.g. via `MatterActor::write`).
///
/// Enforces the 2026-12-25 20:39 anti-reordering rule:
/// - While `head.state == Running`, ordinary messages (`intent != Steer`) ALWAYS
///   enter the persistent `排队消息` tray (`QueuedForNextTurn` / `QueuedTurnBoundary`)
///   so the conversation stream stays strictly `Q1 -> A1 -> Q2 -> A2` until the
///   current turn finishes.
/// - Only explicit `intent == Steer` (or `QueueActionKind::SendNow`) requests live
///   mid-turn injection when the engine supports it and no approval is pending.
pub fn enqueue_or_resume_delivery(
    db: &Connection,
    cmd: &EnqueueDeliveryCmd,
) -> Result<EnqueueDeliveryOutcome> {
    if !check_schema_and_v11_completeness(db)? {
        return Err(Error::Version(10));
    }
    if cmd.delivery_id.trim().is_empty()
        || cmd.delivery_id.contains('\0')
        || cmd.scope.trim().is_empty()
        || cmd.scope.contains('\0')
        || cmd.target_id.trim().is_empty()
        || cmd.target_id.contains('\0')
        || cmd.sender_ref.trim().is_empty()
        || cmd.sender_ref.contains('\0')
        || cmd.body_text.len() > MAX_DELIVERY_BODY_BYTES
    {
        return Err(Error::Invalid);
    }
    let attachments = validate_attachments_array(&cmd.attachments_json)?;
    if cmd.body_text.trim().is_empty() && attachments.is_empty() {
        return Err(Error::Invalid);
    }
    let digest = body_sha256_hex(&cmd.body_text);

    // 1. Idempotency check on `delivery_id` (full content, sender, intent, and integrity).
    if let Some(existing) = get_delivery_by_id(db, &cmd.delivery_id)? {
        let existing_atts = main_chat::verify_delivery_row_integrity(&existing)?;
        if main_chat::tray_cmd_matches_delivery(
            cmd,
            &attachments,
            &existing,
            &existing_atts,
            &cmd.target_id,
        ) {
            let head = get_delivery_head(db, &cmd.scope, cmd.target_kind, &cmd.target_id)?
                .ok_or(Error::Corrupt)?;
            return Ok(EnqueueDeliveryOutcome::Deduped {
                row: existing,
                head,
            });
        }
        return Ok(EnqueueDeliveryOutcome::OperationConflict);
    }

    // Keep legacy running-head enqueues, but never use this path to
    // resume a pause or jump ahead of an occupied conversation.
    if cmd.target_kind == DeliveryTargetKind::MainChat {
        let slot = super::read_scheduler_slot(db, &cmd.scope, cmd.target_kind, &cmd.target_id)?;
        if slot.slot_phase == super::ExecutionSlotPhase::RecoveryBlocked {
            return Ok(EnqueueDeliveryOutcome::EffectUnknownRequiresAck);
        }
        if slot.drain_policy != super::QueueDrainPolicy::Auto
            || super::scheduler::has_parent_claim(db, &cmd.scope, &cmd.target_id)?
            || (!slot.slot_phase.is_busy()
                && (!super::scheduler::may_advance_tray(db, &cmd.scope, &cmd.target_id)?
                  || db.prepare("SELECT 1 FROM worker_deliveries WHERE scope=?1 AND target_kind='main_chat'
                         AND target_id=?2 AND delivery_status IN ('queued','claimed')")?
                    .exists(params![cmd.scope, cmd.target_id])?))
        {
            return Err(Error::Conflict);
        }
    }

    // 2. Load or initialize delivery head.
    let head = match get_delivery_head(db, &cmd.scope, cmd.target_kind, &cmd.target_id)? {
        Some(h) => h,
        None => sync_delivery_head(
            db,
            &SyncHeadCmd {
                scope: cmd.scope.clone(),
                target_kind: cmd.target_kind,
                target_id: cmd.target_id.clone(),
                matter_id: cmd.matter_id.clone(),
                run_id: cmd.run_id.clone(),
                session_id: cmd.session_id.clone(),
                state: DeliveryHeadState::Idle,
                engine_kind: cmd.engine_kind,
                supports_mid_turn_steer: cmd.supports_mid_turn_steer,
                active_turn_id: None,
                pending_approval: false,
                superseded_by_run_id: None,
                now_ms: cmd.now_ms,
            },
        )?,
    };

    // A risk acknowledgement is not a receipt for an earlier handoff.
    if has_unconfirmed_handoff(db, &cmd.scope, cmd.target_kind, &cmd.target_id)? {
        return Ok(EnqueueDeliveryOutcome::EffectUnknownRequiresAck);
    }

    // 3. Hard gates: superseded or unacknowledged write-mode `effect_unknown`.
    if head.state == DeliveryHeadState::Superseded {
        return Ok(EnqueueDeliveryOutcome::SessionSuperseded {
            superseded_by_run_id: head.superseded_by_run_id.unwrap_or_default(),
        });
    }
    if head.state == DeliveryHeadState::EffectUnknown && cmd.write_mode && !cmd.ack_unknown_risk {
        return Ok(EnqueueDeliveryOutcome::EffectUnknownRequiresAck);
    }

    // Keep the target revision with the fresh insertion. Both the actor's
    // plain command and a Strong write returning an item receipt use this
    // path. Replays, refusals and conflicts returned above do not advance it.
    let outcome = insert_fresh_delivery_in_tx(db, cmd, &head, &attachments, &digest)?;
    super::bump_slot_revision(db, &cmd.scope, cmd.target_kind, &cmd.target_id, cmd.now_ms)?;
    Ok(outcome)
}

pub(super) fn insert_fresh_delivery_in_tx(
    db: &Connection,
    cmd: &EnqueueDeliveryCmd,
    head: &WorkerDeliveryHead,
    attachments: &[Value],
    digest: &str,
) -> Result<EnqueueDeliveryOutcome> {
    // 4. Record audit event & retry reset for host-verified `user -> matter_run`.
    let linked_event_id = if cmd.sender_kind == DeliverySenderKind::User
        && cmd.target_kind == DeliveryTargetKind::MatterRun
    {
        if let (Some(mid), Some(rid)) = (head.matter_id.as_deref(), head.run_id.as_deref()) {
            record_user_matter_followup_and_reset_retries(
                db,
                &cmd.scope,
                mid,
                rid,
                &cmd.delivery_id,
                &cmd.sender_ref,
                &cmd.body_text,
                cmd.now_ms,
            )?
        } else {
            None
        }
    } else {
        None
    };

    let seq = head.next_seq;
    let lease_until = cmd.now_ms.saturating_add(cmd.claim_ttl_ms.max(5_000));
    let (matter_id, run_id) = match cmd.target_kind {
        DeliveryTargetKind::MatterRun => (head.matter_id.as_deref(), head.run_id.as_deref()),
        DeliveryTargetKind::StandaloneWorker | DeliveryTargetKind::MainChat => {
            (None, head.run_id.as_deref())
        }
    };

    // A delivery racing a stop stays queued. Only an explicit follow-up
    // after settlement can start a new epoch, never ahead of paused input.
    let pause = super::stopped::stopped_worker(db, head)?.map(|(policy, _)| policy);
    let explicit_followup = head.state == DeliveryHeadState::Settled
        && cmd.intent == DeliveryIntent::Followup
        && matches!(
            cmd.sender_kind,
            DeliverySenderKind::User | DeliverySenderKind::ParentBot
        );
    let keep_queued = pause.is_some()
        && (!explicit_followup
            || super::count_queued_for_target(db, &cmd.scope, cmd.target_kind, &cmd.target_id)?
                > 0);
    // 5. State-driven atomic routing.
    match (head.state, keep_queued) {
        (DeliveryHeadState::Running, false) => {
            let can_steer_now = attachments.is_empty()
                && cmd.intent == DeliveryIntent::Steer
                && head.supports_mid_turn_steer
                && !head.pending_approval;
            if can_steer_now
                && head.engine_kind == DeliveryEngineKind::Codex
                && (cmd.target_kind != DeliveryTargetKind::MainChat
                    || head.active_turn_id.is_some())
            {
                db.execute(
                    "UPDATE worker_delivery_heads SET next_seq=next_seq+1, version=version+1, updated_at=?4
                     WHERE scope=?1 AND target_kind=?2 AND target_id=?3",
                    params![cmd.scope, cmd.target_kind.as_str(), cmd.target_id, cmd.now_ms],
                )?;
                db.execute(
                    "INSERT INTO worker_deliveries(
                        delivery_id, scope, target_kind, target_id, matter_id, run_id, seq,
                        priority_rank, sender_kind, sender_ref, intent, body_text, body_sha256,
                        attachments_json, delivery_status, delivery_mode, target_epoch,
                        linked_event_id, ack_unknown_risk, interrupt_requested,
                        claim_owner, claim_lease_until, version, created_at, updated_at
                     ) VALUES(?1,?2,?3,?4,?5,?6,?7,100,?8,?9,?10,?11,?12,?13,'claimed','steered_live',?14,?15,?16,?17,?18,?19,1,?20,?20)",
                    params![
                        cmd.delivery_id,
                        cmd.scope,
                        cmd.target_kind.as_str(),
                        cmd.target_id,
                        matter_id,
                        run_id,
                        seq,
                        cmd.sender_kind.as_str(),
                        cmd.sender_ref,
                        cmd.intent.as_str(),
                        cmd.body_text,
                        digest,
                        cmd.attachments_json,
                        head.current_epoch,
                        linked_event_id,
                        i64::from(cmd.ack_unknown_risk),
                        i64::from(cmd.interrupt_requested),
                        cmd.claim_owner,
                        lease_until,
                        cmd.now_ms,
                    ],
                )?;
                let updated_head =
                    get_delivery_head(db, &cmd.scope, cmd.target_kind, &cmd.target_id)?
                        .ok_or(Error::Conflict)?;
                let row = get_delivery_by_id(db, &cmd.delivery_id)?.ok_or(Error::Conflict)?;
                Ok(EnqueueDeliveryOutcome::SteerLiveTicket {
                    expected_turn_id: updated_head.active_turn_id.clone(),
                    row,
                    head: updated_head,
                })
            } else if can_steer_now && head.engine_kind == DeliveryEngineKind::Peer {
                // Peer Core consumes at the next tool/step boundary with top priority.
                db.execute(
                    "UPDATE worker_delivery_heads SET next_seq=next_seq+1, version=version+1, updated_at=?4
                     WHERE scope=?1 AND target_kind=?2 AND target_id=?3",
                    params![cmd.scope, cmd.target_kind.as_str(), cmd.target_id, cmd.now_ms],
                )?;
                db.execute(
                    "INSERT INTO worker_deliveries(
                        delivery_id, scope, target_kind, target_id, matter_id, run_id, seq,
                        priority_rank, sender_kind, sender_ref, intent, body_text, body_sha256,
                        attachments_json, delivery_status, delivery_mode, target_epoch,
                        linked_event_id, ack_unknown_risk, interrupt_requested,
                        version, created_at, updated_at
                     ) VALUES(?1,?2,?3,?4,?5,?6,?7,100,?8,?9,?10,?11,?12,?13,'queued','queued_turn_boundary',?14,?15,?16,?17,1,?18,?18)",
                    params![
                        cmd.delivery_id,
                        cmd.scope,
                        cmd.target_kind.as_str(),
                        cmd.target_id,
                        matter_id,
                        run_id,
                        seq,
                        cmd.sender_kind.as_str(),
                        cmd.sender_ref,
                        cmd.intent.as_str(),
                        cmd.body_text,
                        digest,
                        cmd.attachments_json,
                        head.current_epoch,
                        linked_event_id,
                        i64::from(cmd.ack_unknown_risk),
                        i64::from(cmd.interrupt_requested),
                        cmd.now_ms,
                    ],
                )?;
                let updated_head =
                    get_delivery_head(db, &cmd.scope, cmd.target_kind, &cmd.target_id)?
                        .ok_or(Error::Conflict)?;
                let row = get_delivery_by_id(db, &cmd.delivery_id)?.ok_or(Error::Conflict)?;
                Ok(EnqueueDeliveryOutcome::QueuedTurnBoundary {
                    row,
                    head: updated_head,
                })
            } else {
                // Default running-turn anti-reordering behavior (2026-12-25 20:39):
                // Enter persistent `排队消息` tray; send in FIFO order once current turn settles.
                let priority = if cmd.intent == DeliveryIntent::Steer {
                    100
                } else {
                    0
                };
                let reason = if head.pending_approval {
                    "pending_approval"
                } else if !head.supports_mid_turn_steer {
                    "engine_no_mid_turn_steer"
                } else {
                    "turn_in_progress"
                };
                db.execute(
                    "UPDATE worker_delivery_heads SET next_seq=next_seq+1, version=version+1, updated_at=?4
                     WHERE scope=?1 AND target_kind=?2 AND target_id=?3",
                    params![cmd.scope, cmd.target_kind.as_str(), cmd.target_id, cmd.now_ms],
                )?;
                db.execute(
                    "INSERT INTO worker_deliveries(
                        delivery_id, scope, target_kind, target_id, matter_id, run_id, seq,
                        priority_rank, sender_kind, sender_ref, intent, body_text, body_sha256,
                        attachments_json, delivery_status, delivery_mode, target_epoch,
                        linked_event_id, ack_unknown_risk, interrupt_requested,
                        version, created_at, updated_at
                     ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,'queued','queued_for_next_turn',?15,?16,?17,?18,1,?19,?19)",
                    params![
                        cmd.delivery_id,
                        cmd.scope,
                        cmd.target_kind.as_str(),
                        cmd.target_id,
                        matter_id,
                        run_id,
                        seq,
                        priority,
                        cmd.sender_kind.as_str(),
                        cmd.sender_ref,
                        cmd.intent.as_str(),
                        cmd.body_text,
                        digest,
                        cmd.attachments_json,
                        head.current_epoch,
                        linked_event_id,
                        i64::from(cmd.ack_unknown_risk),
                        i64::from(cmd.interrupt_requested),
                        cmd.now_ms,
                    ],
                )?;
                let updated_head =
                    get_delivery_head(db, &cmd.scope, cmd.target_kind, &cmd.target_id)?
                        .ok_or(Error::Conflict)?;
                let row = get_delivery_by_id(db, &cmd.delivery_id)?.ok_or(Error::Conflict)?;
                Ok(EnqueueDeliveryOutcome::QueuedForNextTurn {
                    row,
                    head: updated_head,
                    reason: reason.to_owned(),
                })
            }
        }
        (DeliveryHeadState::Stopping, _) | (_, true) => {
            db.execute(
                "UPDATE worker_delivery_heads SET next_seq=next_seq+1, version=version+1, updated_at=?4
                 WHERE scope=?1 AND target_kind=?2 AND target_id=?3",
                params![cmd.scope, cmd.target_kind.as_str(), cmd.target_id, cmd.now_ms],
            )?;
            db.execute(
                "INSERT INTO worker_deliveries(
                    delivery_id, scope, target_kind, target_id, matter_id, run_id, seq,
                    priority_rank, sender_kind, sender_ref, intent, body_text, body_sha256,
                    attachments_json, delivery_status, delivery_mode, target_epoch,
                    linked_event_id, ack_unknown_risk, interrupt_requested,
                    version, created_at, updated_at
                 ) VALUES(?1,?2,?3,?4,?5,?6,?7,0,?8,?9,?10,?11,?12,?13,'queued','queued_for_next_turn',?14,?15,?16,?17,1,?18,?18)",
                params![
                    cmd.delivery_id,
                    cmd.scope,
                    cmd.target_kind.as_str(),
                    cmd.target_id,
                    matter_id,
                    run_id,
                    seq,
                    cmd.sender_kind.as_str(),
                    cmd.sender_ref,
                    cmd.intent.as_str(),
                    cmd.body_text,
                    digest,
                    cmd.attachments_json,
                    head.current_epoch,
                    linked_event_id,
                    i64::from(cmd.ack_unknown_risk),
                    i64::from(cmd.interrupt_requested),
                    cmd.now_ms,
                ],
            )?;
            if keep_queued {
                super::reconcile_stopped_worker(db, &cmd.scope, &cmd.target_id, cmd.now_ms)?;
            }
            let updated_head = get_delivery_head(db, &cmd.scope, cmd.target_kind, &cmd.target_id)?
                .ok_or(Error::Conflict)?;
            let row = get_delivery_by_id(db, &cmd.delivery_id)?.ok_or(Error::Conflict)?;
            Ok(EnqueueDeliveryOutcome::QueuedForNextTurn {
                row,
                head: updated_head,
                reason: pause.map_or("target_stopping", |p| p.as_str()).to_owned(),
            })
        }
        (
            DeliveryHeadState::Idle
            | DeliveryHeadState::Settled
            | DeliveryHeadState::WaitingQuestion
            | DeliveryHeadState::EffectUnknown,
            false,
        ) => {
            let bump_epoch = matches!(
                head.state,
                DeliveryHeadState::Settled | DeliveryHeadState::EffectUnknown
            );
            let new_epoch = if bump_epoch {
                head.current_epoch.saturating_add(1)
            } else {
                head.current_epoch
            };
            let changed = db.execute(
                "UPDATE worker_delivery_heads
                 SET current_epoch=?4, state='running', next_seq=next_seq+1,
                     version=version+1, updated_at=?5
                 WHERE scope=?1 AND target_kind=?2 AND target_id=?3 AND version=?6",
                params![
                    cmd.scope,
                    cmd.target_kind.as_str(),
                    cmd.target_id,
                    new_epoch,
                    cmd.now_ms,
                    head.version,
                ],
            )?;
            if changed != 1 {
                return Err(Error::Conflict);
            }
            db.execute(
                "INSERT INTO worker_deliveries(
                    delivery_id, scope, target_kind, target_id, matter_id, run_id, seq,
                    priority_rank, sender_kind, sender_ref, intent, body_text, body_sha256,
                    attachments_json, delivery_status, delivery_mode, target_epoch,
                    linked_event_id, ack_unknown_risk, interrupt_requested,
                    claim_owner, claim_lease_until, version, created_at, updated_at
                 ) VALUES(?1,?2,?3,?4,?5,?6,?7,0,?8,?9,?10,?11,?12,?13,'claimed','resumed_in_place',?14,?15,?16,?17,?18,?19,1,?20,?20)",
                params![
                    cmd.delivery_id,
                    cmd.scope,
                    cmd.target_kind.as_str(),
                    cmd.target_id,
                    matter_id,
                    run_id,
                    seq,
                    cmd.sender_kind.as_str(),
                    cmd.sender_ref,
                    cmd.intent.as_str(),
                    cmd.body_text,
                    digest,
                    cmd.attachments_json,
                    new_epoch,
                    linked_event_id,
                    i64::from(cmd.ack_unknown_risk),
                    i64::from(cmd.interrupt_requested),
                    cmd.claim_owner,
                    lease_until,
                    cmd.now_ms,
                ],
            )?;
            if pause.is_some() {
                super::stopped::prepare_resumed_worker(db, head, cmd.now_ms)?;
            }
            let updated_head = get_delivery_head(db, &cmd.scope, cmd.target_kind, &cmd.target_id)?
                .ok_or(Error::Conflict)?;
            let row = get_delivery_by_id(db, &cmd.delivery_id)?.ok_or(Error::Conflict)?;
            Ok(EnqueueDeliveryOutcome::ResumedInPlaceClaimed {
                row,
                head: updated_head,
                new_epoch,
                owner_reset_event_id: linked_event_id,
            })
        }
        (DeliveryHeadState::Superseded, false) => unreachable!(),
    }
}

// Scoped follow-ups have no legacy claim, mutation or acknowledgment right.
pub(crate) const FOLLOWUP_OWNER: &str = "owner:desktop:followup";

fn guard_legacy_claim(
    db: &Connection,
    scope: &str,
    kind: DeliveryTargetKind,
    target: &str,
) -> Result<()> {
    if kind == DeliveryTargetKind::MatterRun
        && db.prepare("SELECT 1 FROM worker_deliveries
            WHERE scope=? AND target_kind='matter_run' AND target_id=? AND sender_ref=? AND delivery_status='queued'")?
            .exists(params![scope, target, FOLLOWUP_OWNER])?
    {
        return Err(Error::Conflict);
    }
    Ok(())
}

/// Atomic `running <-> settled` boundary check (ADR 175 §5).
/// If any `queued` deliveries exist for the target, NEVER transitions to `settled`;
/// instead claims the next FIFO batch (`priority_rank DESC, seq ASC`) while keeping
/// `state = 'running'`. Otherwise atomically marks `state = 'settled'`.
pub fn try_settle_or_continue(
    db: &Connection,
    cmd: &SettleOrContinueCmd,
) -> Result<SettleOrContinueOutcome> {
    guard_legacy_claim(db, &cmd.scope, cmd.target_kind, &cmd.target_id)?;
    let head = get_delivery_head(db, &cmd.scope, cmd.target_kind, &cmd.target_id)?
        .ok_or(Error::Unknown)?;
    if cmd.target_kind == DeliveryTargetKind::MainChat {
        let slot = super::read_scheduler_slot(db, &cmd.scope, cmd.target_kind, &cmd.target_id)?;
        if slot.drain_policy != super::QueueDrainPolicy::Auto
            || head.pending_approval
            || head.superseded_by_run_id.is_some()
            || matches!(
                slot.slot_phase,
                super::ExecutionSlotPhase::Stopping | super::ExecutionSlotPhase::RecoveryBlocked
            )
            || !super::scheduler::may_advance_tray(db, &cmd.scope, &cmd.target_id)?
            || has_unclaimed_dual_retention(db, &cmd.scope, &cmd.target_id)?
        {
            return Err(Error::Conflict);
        }
    }
    if has_unconfirmed_handoff(db, &cmd.scope, cmd.target_kind, &cmd.target_id)?
        || db
            .prepare(
                "SELECT 1 FROM worker_deliveries WHERE scope=?1 AND target_kind=?2 AND target_id=?3
        AND delivery_status='claimed' AND (target_kind='main_chat' OR delivery_mode='steered_live' OR claim_owner='peer-boundary')",
            )?
            .exists(params![cmd.scope, cmd.target_kind.as_str(), cmd.target_id])?
    {
        return Err(Error::Conflict);
    }
    if cmd.target_kind == DeliveryTargetKind::MatterRun
        && super::read_scheduler_slot(db, &cmd.scope, cmd.target_kind, &cmd.target_id)?.drain_policy
            != super::QueueDrainPolicy::Auto
    {
        return Err(Error::Conflict);
    }
    let limit = if cmd.target_kind == DeliveryTargetKind::MainChat {
        1
    } else {
        cmd.max_batch.clamp(1, 32) as i64
    };
    let sql = format!(
        "SELECT {DELIVERY_COLS} FROM worker_deliveries
         WHERE scope=?1 AND target_kind=?2 AND target_id=?3 AND delivery_status='queued'
         ORDER BY priority_rank DESC, seq ASC
         LIMIT ?4"
    );
    let mut stmt = db.prepare(&sql)?;
    let queued: Vec<WorkerDeliveryRow> = stmt
        .query_map(
            params![cmd.scope, cmd.target_kind.as_str(), cmd.target_id, limit],
            read_delivery,
        )?
        .collect::<rusqlite::Result<_>>()?;
    if !queued.is_empty() {
        let resumed = head.state == DeliveryHeadState::Settled
            && super::stopped::stopped_worker(db, &head)?.is_some();
        let epoch = if resumed {
            head.current_epoch.checked_add(1).ok_or(Error::Conflict)?
        } else {
            head.current_epoch
        };
        let lease_until = cmd.now_ms.saturating_add(cmd.claim_ttl_ms.max(5_000));
        let mut claimed = Vec::with_capacity(queued.len());
        for item in queued {
            let changed = db.execute(
                "UPDATE worker_deliveries
                 SET delivery_status='claimed', claim_owner=?2, claim_lease_until=?3,
                     target_epoch=?4, version=version+1, updated_at=?5
                 WHERE delivery_id=?1 AND delivery_status='queued' AND version=?6",
                params![
                    item.delivery_id,
                    cmd.claim_owner,
                    lease_until,
                    epoch,
                    cmd.now_ms,
                    item.version,
                ],
            )?;
            if changed != 1 {
                return Err(Error::Conflict);
            }
            claimed.push(get_delivery_by_id(db, &item.delivery_id)?.ok_or(Error::Conflict)?);
        }
        if !claimed.is_empty() {
            db.execute(
                "UPDATE worker_delivery_heads
                 SET state='running', current_epoch=?5, active_turn_id=NULL, version=version+1, updated_at=?4
                 WHERE scope=?1 AND target_kind=?2 AND target_id=?3",
                params![
                    cmd.scope,
                    cmd.target_kind.as_str(),
                    cmd.target_id,
                    cmd.now_ms,
                    epoch
                ],
            )?;
            if resumed {
                super::stopped::prepare_resumed_worker(db, &head, cmd.now_ms)?;
            }
            let updated_head = get_delivery_head(db, &cmd.scope, cmd.target_kind, &cmd.target_id)?
                .ok_or(Error::Conflict)?;
            return Ok(SettleOrContinueOutcome::ContinueWithClaimed {
                head: updated_head,
                claimed,
            });
        }
    }

    db.execute(
        "UPDATE worker_delivery_heads
         SET state='settled', active_turn_id=NULL, pending_approval=0, version=version+1, updated_at=?4
         WHERE scope=?1 AND target_kind=?2 AND target_id=?3",
        params![cmd.scope, cmd.target_kind.as_str(), cmd.target_id, cmd.now_ms],
    )?;
    let updated_head = get_delivery_head(db, &cmd.scope, cmd.target_kind, &cmd.target_id)?
        .ok_or(Error::Conflict)?;
    Ok(SettleOrContinueOutcome::Settled { head: updated_head })
}

#[derive(Debug, Clone, Copy)]
pub enum SteerReceipt {
    Accepted,
    NotDispatched,
    Unknown,
}

/// A late response cannot settle a different queue version, epoch or turn.
pub fn settle_steer(
    db: &Connection,
    ticket: &WorkerDeliveryRow,
    turn: Option<&str>,
    receipt: SteerReceipt,
    now: i64,
) -> Result<()> {
    if ticket.delivery_status != DeliveryStatus::Claimed
        || ticket.delivery_mode != Some(DeliveryMode::SteeredLive)
        || get_delivery_by_id(db, &ticket.delivery_id)?.as_ref() != Some(ticket)
    {
        return Err(Error::Conflict);
    }
    let head = get_delivery_head(db, &ticket.scope, ticket.target_kind, &ticket.target_id)?
        .ok_or(Error::Conflict)?;
    // A delivery key survives multiple claims. The callback must name
    // this exact still-live claim. No receipt can infer non-dispatch from
    // expiry, a changed head, or the absence of an acknowledgement.
    if head.active_turn_id.as_deref() != turn
        || ticket.target_epoch != head.current_epoch
        || head.matter_id != ticket.matter_id
        || head.run_id != ticket.run_id
        || head.superseded_by_run_id.is_some()
        || ticket
            .claim_owner
            .as_deref()
            .is_none_or(|owner| owner.trim().is_empty())
        || ticket.claim_lease_until.is_none_or(|until| until <= now)
        || has_unconfirmed_handoff(db, &ticket.scope, ticket.target_kind, &ticket.target_id)?
    {
        return Err(Error::Fenced);
    }
    let changed = match receipt {
        SteerReceipt::Unknown => return block_unconfirmed_delivery(db, ticket, now),
        SteerReceipt::Accepted => {
            db.execute("UPDATE worker_deliveries SET delivery_status='steered_live',acked_turn_id=?2,
                claim_owner=NULL,claim_lease_until=NULL,version=version+1,updated_at=?3 WHERE delivery_id=?1
                AND delivery_status='claimed' AND version=?4 AND claim_owner=?5 AND claim_lease_until>?3",
                params![ticket.delivery_id,turn,now,ticket.version,ticket.claim_owner])?
        }
        SteerReceipt::NotDispatched => {
            if ticket.ack_unknown_risk || ticket.acked_turn_id.is_some()
                || turn.is_none_or(|id| id.trim().is_empty())
                || head.state != DeliveryHeadState::Running
                || head.engine_kind != DeliveryEngineKind::Codex
                || !db.prepare("SELECT 1 FROM workspace_writer WHERE workspace_id=?1
                     AND mode='active' AND lease_until>?2")?.exists(params![ticket.scope,now])? {
                return Err(Error::Fenced);
            }
            db.execute("UPDATE worker_deliveries SET delivery_status='queued',delivery_mode='resumed_in_place',
                priority_rank=MAX(priority_rank,1000),claim_owner=NULL,claim_lease_until=NULL,
                version=version+1,updated_at=?2 WHERE delivery_id=?1 AND delivery_status='claimed'
                AND version=?3 AND claim_owner=?4 AND claim_lease_until>?2",
                params![ticket.delivery_id,now,ticket.version,ticket.claim_owner])?
        }
    };
    if changed != 1 {
        return Err(Error::Conflict);
    }
    super::scheduler::bump_slot_revision(
        db,
        &ticket.scope,
        ticket.target_kind,
        &ticket.target_id,
        now,
    )?;
    Ok(())
}

fn has_unconfirmed_handoff(
    db: &Connection,
    scope: &str,
    kind: DeliveryTargetKind,
    target: &str,
) -> Result<bool> {
    let slot = super::scheduler::read_scheduler_slot(db, scope, kind, target)?;
    Ok(
        slot.slot_phase == super::ExecutionSlotPhase::RecoveryBlocked
            && (kind == DeliveryTargetKind::MainChat
                || slot.pause_reason.as_deref() == Some("delivery_unconfirmed")),
    )
}

fn block_unconfirmed_delivery(db: &Connection, row: &WorkerDeliveryRow, now: i64) -> Result<()> {
    let head = get_delivery_head(db, &row.scope, row.target_kind, &row.target_id)?
        .ok_or(Error::Conflict)?;
    let slot =
        super::scheduler::read_scheduler_slot(db, &row.scope, row.target_kind, &row.target_id)?;
    if slot.slot_phase == super::ExecutionSlotPhase::RecoveryBlocked {
        return Ok(());
    }
    super::scheduler::set_slot_phase(
        db,
        &row.scope,
        row.target_kind,
        &row.target_id,
        super::ExecutionSlotPhase::RecoveryBlocked,
        None,
        Some(false),
        Some(super::QueueDrainPolicy::PausedAfterFailure),
        Some(Some("delivery_unconfirmed")),
        slot.owner_epoch.as_deref(),
        head.engine_kind,
        head.supports_mid_turn_steer,
        now,
    )?;
    Ok(())
}

/// Reserve an immutable Peer turn-boundary row before the conversation
/// host sees its contents. Only a successful durable append may close it.
pub(crate) fn boundary_handoff(
    db: &Connection,
    row: &WorkerDeliveryRow,
    receipt: Option<&str>,
    now: i64,
) -> Result<WorkerDeliveryRow> {
    let head = get_delivery_head(db, &row.scope, row.target_kind, &row.target_id)?
        .ok_or(Error::Conflict)?;
    if head.current_epoch != row.target_epoch
        || head.engine_kind != DeliveryEngineKind::Peer
        || head.state != DeliveryHeadState::Running
        || head.pending_approval
        || row.delivery_mode != Some(DeliveryMode::QueuedTurnBoundary)
        || !validate_attachments_array(&row.attachments_json)?.is_empty()
        || get_delivery_by_id(db, &row.delivery_id)?.as_ref() != Some(row)
        || has_unconfirmed_handoff(db, &row.scope, row.target_kind, &row.target_id)?
    {
        return Err(Error::Conflict);
    }
    let changed = if let Some(id) = receipt {
        if id != format!("worker-input-{}", row.delivery_id) {
            return Err(Error::Invalid);
        }
        db.execute("UPDATE worker_deliveries SET delivery_status='delivered',acked_turn_id=?2,claim_owner=NULL,claim_lease_until=NULL,updated_at=?3,version=version+1
            WHERE delivery_id=?1 AND delivery_status='claimed' AND claim_owner='peer-boundary' AND claim_lease_until>?3",params![row.delivery_id,id,now])?
    } else {
        db.execute("UPDATE worker_deliveries SET delivery_status='claimed',claim_owner='peer-boundary',claim_lease_until=?2,updated_at=?3,version=version+1
            WHERE delivery_id=?1 AND delivery_status='queued'",params![row.delivery_id,now.saturating_add(120_000),now])?
    };
    if changed != 1 {
        return Err(Error::Conflict);
    }
    super::scheduler::bump_slot_revision(db, &row.scope, row.target_kind, &row.target_id, now)?;
    get_delivery_by_id(db, &row.delivery_id)?.ok_or(Error::Conflict)
}

#[cfg(test)]
pub fn mark_deliveries_delivered(
    db: &Connection,
    delivery_ids: &[String],
    mode: DeliveryMode,
    acked_turn_id: Option<&str>,
    now_ms: i64,
) -> Result<usize> {
    let mut count = 0usize;
    for id in delivery_ids {
        count += db.execute(
            "UPDATE worker_deliveries
             SET delivery_status='delivered', delivery_mode=?2, acked_turn_id=COALESCE(?3, acked_turn_id),
                 claim_owner=NULL, claim_lease_until=NULL, version=version+1, updated_at=?4
             WHERE delivery_id=?1 AND delivery_status IN ('claimed','queued','steered_live') AND NOT (target_kind='matter_run' AND sender_ref=?5)",
            params![id, mode.as_str(), acked_turn_id, now_ms, FOLLOWUP_OWNER],
        )?;
    }
    Ok(count)
}

pub fn list_queued_deliveries(
    db: &Connection,
    scope: &str,
    target_kind: DeliveryTargetKind,
    target_id: &str,
) -> Result<Vec<WorkerDeliveryRow>> {
    version(db)?;
    if !super::has_v11_schema(db)? {
        return Ok(Vec::new());
    }
    let sql = format!(
        "SELECT {DELIVERY_COLS} FROM worker_deliveries
         WHERE scope=?1 AND target_kind=?2 AND target_id=?3 AND delivery_status='queued'
         ORDER BY priority_rank DESC, seq ASC"
    );
    let mut stmt = db.prepare(&sql)?;
    let rows = stmt
        .query_map(
            params![scope, target_kind.as_str(), target_id],
            read_delivery,
        )?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

pub(super) fn projected_deliveries(
    db: &Connection,
    scope: &str,
    target_kind: DeliveryTargetKind,
    target_id: &str,
) -> Result<Vec<WorkerDeliveryRow>> {
    version(db)?;
    if !super::has_v11_schema(db)? {
        return Ok(Vec::new());
    }
    let sql = format!(
        "SELECT {DELIVERY_COLS} FROM worker_deliveries
         WHERE scope=?1 AND target_kind=?2 AND target_id=?3 AND delivery_status IN ('claimed','queued')
         ORDER BY (delivery_status='claimed') DESC, priority_rank DESC, seq ASC"
    );
    let mut stmt = db.prepare(&sql)?;
    let rows = stmt
        .query_map(
            params![scope, target_kind.as_str(), target_id],
            read_delivery,
        )?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

pub fn list_all_queued_for_scope(db: &Connection, scope: &str) -> Result<Vec<WorkerDeliveryRow>> {
    version(db)?;
    if !super::has_v11_schema(db)? {
        return Ok(Vec::new());
    }
    let sql = format!(
        "SELECT {DELIVERY_COLS} FROM worker_deliveries
         WHERE scope=?1 AND delivery_status='queued'
         ORDER BY target_kind ASC, target_id ASC, priority_rank DESC, seq ASC"
    );
    let mut stmt = db.prepare(&sql)?;
    let rows = stmt
        .query_map([scope], read_delivery)?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// CAS-protected queue controls (`SendNow`, `SendAll`, `Cancel`, `Edit`, `WithdrawToEdit`).
pub fn apply_queue_action(db: &Connection, cmd: &QueueActionCmd) -> Result<QueueActionOutcome> {
    guard_legacy_claim(db, &cmd.scope, cmd.target_kind, &cmd.target_id)?;
    let head = get_delivery_head(db, &cmd.scope, cmd.target_kind, &cmd.target_id)?;
    if matches!(
        &cmd.action,
        QueueActionKind::SendNow { .. }
            | QueueActionKind::SendAll { .. }
            | QueueActionKind::ResumeQueue
    ) && has_unconfirmed_handoff(db, &cmd.scope, cmd.target_kind, &cmd.target_id)?
    {
        return Err(Error::Conflict);
    }
    let may_interrupt = cmd.target_kind != DeliveryTargetKind::MainChat
        || (head.as_ref().is_some_and(|h| h.active_turn_id.is_some())
            && !super::scheduler::has_parent_claim(db, &cmd.scope, &cmd.target_id)?);
    let count_remaining = |db: &Connection| -> Result<usize> {
        let n: i64 = db.query_row(
            "SELECT COUNT(*) FROM worker_deliveries
             WHERE scope=?1 AND target_kind=?2 AND target_id=?3 AND delivery_status='queued'",
            params![cmd.scope, cmd.target_kind.as_str(), cmd.target_id],
            |r| r.get(0),
        )?;
        Ok(n.max(0) as usize)
    };

    match &cmd.action {
        QueueActionKind::Cancel {
            delivery_id,
            expected_version,
        }
        | QueueActionKind::WithdrawToEdit {
            delivery_id,
            expected_version,
        } => {
            let Some(existing) = get_delivery_by_id(db, delivery_id)? else {
                return Ok(QueueActionOutcome::NotFound);
            };
            if existing.scope != cmd.scope
                || existing.target_kind != cmd.target_kind
                || existing.target_id != cmd.target_id
            {
                return Ok(QueueActionOutcome::NotFound);
            }
            if existing.delivery_status != DeliveryStatus::Queued {
                return Ok(QueueActionOutcome::AlreadyDispatched {
                    remaining_count: count_remaining(db)?,
                });
            }
            let changed = db.execute(
                "UPDATE worker_deliveries
                 SET delivery_status='cancelled', version=version+1, updated_at=?3
                 WHERE delivery_id=?1 AND delivery_status='queued' AND version=?2",
                params![delivery_id, expected_version, cmd.now_ms],
            )?;
            if changed != 1 {
                return Ok(QueueActionOutcome::AlreadyDispatched {
                    remaining_count: count_remaining(db)?,
                });
            }
            let updated = get_delivery_by_id(db, delivery_id)?;
            let remaining = count_remaining(db)?;
            let _ = super::scheduler::reset_drain_policy_if_empty(
                db,
                &cmd.scope,
                cmd.target_kind,
                &cmd.target_id,
                cmd.now_ms,
            )?;
            Ok(QueueActionOutcome::Applied {
                head,
                affected: updated,
                steer_live_ticket: false,
                expected_turn_id: None,
                interrupt_requested: false,
                restored_text: Some(existing.body_text),
                restored_attachments_json: Some(existing.attachments_json),
                remaining_count: remaining,
            })
        }
        QueueActionKind::ResumeQueue => {
            let _ = super::scheduler::resume_queue_policy(
                db,
                &cmd.scope,
                cmd.target_kind,
                &cmd.target_id,
                cmd.now_ms,
            )?;
            Ok(QueueActionOutcome::Applied {
                head,
                affected: None,
                steer_live_ticket: false,
                expected_turn_id: None,
                interrupt_requested: false,
                restored_text: None,
                restored_attachments_json: None,
                remaining_count: count_remaining(db)?,
            })
        }
        QueueActionKind::Edit {
            delivery_id,
            expected_version,
            new_body_text,
        } => {
            if new_body_text.len() > MAX_DELIVERY_BODY_BYTES {
                return Ok(QueueActionOutcome::LimitExceeded {
                    reason: "body_too_large".into(),
                });
            }
            let Some(existing) = get_delivery_by_id(db, delivery_id)? else {
                return Ok(QueueActionOutcome::NotFound);
            };
            if existing.scope != cmd.scope
                || existing.target_kind != cmd.target_kind
                || existing.target_id != cmd.target_id
            {
                return Ok(QueueActionOutcome::NotFound);
            }
            let atts = validate_attachments_array(&existing.attachments_json)?;
            if new_body_text.trim().is_empty() && atts.is_empty() {
                return Err(Error::Invalid);
            }
            if existing.delivery_status != DeliveryStatus::Queued {
                return Ok(QueueActionOutcome::AlreadyDispatched {
                    remaining_count: count_remaining(db)?,
                });
            }
            let digest = body_sha256_hex(new_body_text);
            let changed = db.execute(
                "UPDATE worker_deliveries
                 SET body_text=?3, body_sha256=?4, version=version+1, updated_at=?5
                 WHERE delivery_id=?1 AND delivery_status='queued' AND version=?2",
                params![
                    delivery_id,
                    expected_version,
                    new_body_text,
                    digest,
                    cmd.now_ms
                ],
            )?;
            if changed != 1 {
                return Ok(QueueActionOutcome::AlreadyDispatched {
                    remaining_count: count_remaining(db)?,
                });
            }
            let updated = get_delivery_by_id(db, delivery_id)?;
            let _ = super::scheduler::bump_slot_revision(
                db,
                &cmd.scope,
                cmd.target_kind,
                &cmd.target_id,
                cmd.now_ms,
            )?;
            Ok(QueueActionOutcome::Applied {
                head,
                affected: updated,
                steer_live_ticket: false,
                expected_turn_id: None,
                interrupt_requested: false,
                restored_text: None,
                restored_attachments_json: None,
                remaining_count: count_remaining(db)?,
            })
        }
        QueueActionKind::SendNow {
            delivery_id,
            expected_version,
            interrupt_current,
        } => {
            let Some(existing) = get_delivery_by_id(db, delivery_id)? else {
                return Ok(QueueActionOutcome::NotFound);
            };
            if existing.scope != cmd.scope
                || existing.target_kind != cmd.target_kind
                || existing.target_id != cmd.target_id
            {
                return Ok(QueueActionOutcome::NotFound);
            }
            if existing.delivery_status != DeliveryStatus::Queued {
                return Ok(QueueActionOutcome::AlreadyDispatched {
                    remaining_count: count_remaining(db)?,
                });
            }
            let max_rank: i64 = db.query_row(
                "SELECT COALESCE(MAX(priority_rank), 0) FROM worker_deliveries
                 WHERE scope=?1 AND target_kind=?2 AND target_id=?3 AND delivery_status='queued'",
                params![cmd.scope, cmd.target_kind.as_str(), cmd.target_id],
                |r| r.get(0),
            )?;
            // Priority 1 (explicit user SendNow) always strictly outranks Priority 2 FIFO (0).
            let next_rank = max_rank.saturating_add(10).max(1000);
            let can_steer_live = validate_attachments_array(&existing.attachments_json)?.is_empty()
                && head.as_ref().is_some_and(|h| {
                    h.state == DeliveryHeadState::Running
                        && may_interrupt
                        && h.supports_mid_turn_steer
                        && !h.pending_approval
                });
            let (changed, steer_ticket) = if can_steer_live
                && head
                    .as_ref()
                    .is_some_and(|h| h.engine_kind == DeliveryEngineKind::Codex)
            {
                let lease_until = cmd.now_ms.saturating_add(cmd.claim_ttl_ms.max(5_000));
                let n = db.execute(
                    "UPDATE worker_deliveries
                     SET delivery_status='claimed', delivery_mode='steered_live',
                         priority_rank=?3, interrupt_requested=?4,
                         claim_owner=?5, claim_lease_until=?6,
                         version=version+1, updated_at=?7
                     WHERE delivery_id=?1 AND delivery_status='queued' AND version=?2",
                    params![
                        delivery_id,
                        expected_version,
                        next_rank,
                        i64::from(*interrupt_current),
                        cmd.claim_owner,
                        lease_until,
                        cmd.now_ms,
                    ],
                )?;
                (n, true)
            } else {
                let mode = if can_steer_live {
                    DeliveryMode::QueuedTurnBoundary
                } else {
                    DeliveryMode::QueuedForNextTurn
                };
                let n = db.execute(
                    "UPDATE worker_deliveries
                     SET priority_rank=?3, delivery_mode=?4, interrupt_requested=?5,
                         version=version+1, updated_at=?6
                     WHERE delivery_id=?1 AND delivery_status='queued' AND version=?2",
                    params![
                        delivery_id,
                        expected_version,
                        next_rank,
                        mode.as_str(),
                        i64::from(*interrupt_current),
                        cmd.now_ms,
                    ],
                )?;
                (n, can_steer_live)
            };
            if changed != 1 {
                return Ok(QueueActionOutcome::AlreadyDispatched {
                    remaining_count: count_remaining(db)?,
                });
            }
            let updated = get_delivery_by_id(db, delivery_id)?;
            let _ = super::scheduler::bump_slot_revision(
                db,
                &cmd.scope,
                cmd.target_kind,
                &cmd.target_id,
                cmd.now_ms,
            )?;
            let expected_turn_id = head.as_ref().and_then(|h| h.active_turn_id.clone());
            Ok(QueueActionOutcome::Applied {
                head,
                affected: updated,
                steer_live_ticket: steer_ticket,
                expected_turn_id,
                interrupt_requested: *interrupt_current,
                restored_text: None,
                restored_attachments_json: None,
                remaining_count: count_remaining(db)?,
            })
        }
        QueueActionKind::SendAll {
            coalesced_delivery_id,
            sender_ref,
            interrupt_current,
        } => {
            let queued = list_queued_deliveries(db, &cmd.scope, cmd.target_kind, &cmd.target_id)?;
            if queued.is_empty() {
                return Ok(QueueActionOutcome::AlreadyDispatched { remaining_count: 0 });
            }
            if queued.len() == 1 {
                let single = &queued[0];
                return apply_queue_action(
                    db,
                    &QueueActionCmd {
                        scope: cmd.scope.clone(),
                        target_kind: cmd.target_kind,
                        target_id: cmd.target_id.clone(),
                        claim_owner: cmd.claim_owner.clone(),
                        claim_ttl_ms: cmd.claim_ttl_ms,
                        now_ms: cmd.now_ms,
                        action: QueueActionKind::SendNow {
                            delivery_id: single.delivery_id.clone(),
                            expected_version: single.version,
                            interrupt_current: *interrupt_current,
                        },
                    },
                );
            }

            // Coalesce body_text and deduplicate attachments in FIFO order.
            // If limits (>200 KB or >100 attachments) are exceeded, abort cleanly
            // without modifying any queued items (ADR 175 §7 / Exception #9).
            let mut combined_parts = Vec::with_capacity(queued.len());
            let mut combined_attachments = Vec::<Value>::new();
            let mut seen_attachment_keys = std::collections::HashSet::<String>::new();
            for row in &queued {
                if !row.body_text.trim().is_empty() {
                    combined_parts.push(row.body_text.as_str());
                }
                let atts = validate_attachments_array(&row.attachments_json)?;
                for att in atts {
                    let key = att
                        .get("id")
                        .or_else(|| att.get("path"))
                        .or_else(|| att.get("sha256"))
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| att.to_string());
                    if seen_attachment_keys.insert(key) {
                        combined_attachments.push(att);
                        if combined_attachments.len() > MAX_COALESCED_ATTACHMENTS {
                            return Ok(QueueActionOutcome::LimitExceeded {
                                reason: "attachments_limit_exceeded".into(),
                            });
                        }
                    }
                }
            }
            let combined_text = combined_parts.join("\n\n");
            if combined_text.len() > MAX_DELIVERY_BODY_BYTES {
                return Ok(QueueActionOutcome::LimitExceeded {
                    reason: "body_bytes_limit_exceeded".into(),
                });
            }
            let combined_attachments_json = serde_json::to_string(&combined_attachments)?;
            let digest = body_sha256_hex(&combined_text);
            let head_ref = head.as_ref().ok_or(Error::Unknown)?;
            let next_seq = head_ref.next_seq;
            let max_rank = queued.iter().map(|r| r.priority_rank).max().unwrap_or(0);
            let next_rank = max_rank.saturating_add(10);
            let can_steer_live = may_interrupt
                && combined_attachments.is_empty()
                && head_ref.state == DeliveryHeadState::Running
                && head_ref.supports_mid_turn_steer
                && !head_ref.pending_approval;
            let (status, mode, claim_owner, lease_until, steer_ticket) =
                if can_steer_live && head_ref.engine_kind == DeliveryEngineKind::Codex {
                    (
                        "claimed",
                        DeliveryMode::SteeredLive,
                        Some(cmd.claim_owner.as_str()),
                        Some(cmd.now_ms.saturating_add(cmd.claim_ttl_ms.max(5_000))),
                        true,
                    )
                } else if can_steer_live {
                    ("queued", DeliveryMode::QueuedTurnBoundary, None, None, true)
                } else {
                    ("queued", DeliveryMode::QueuedForNextTurn, None, None, false)
                };

            db.execute(
                "UPDATE worker_delivery_heads SET next_seq=next_seq+1, version=version+1, updated_at=?4
                 WHERE scope=?1 AND target_kind=?2 AND target_id=?3",
                params![cmd.scope, cmd.target_kind.as_str(), cmd.target_id, cmd.now_ms],
            )?;
            let (matter_id, run_id) = match cmd.target_kind {
                DeliveryTargetKind::MatterRun => {
                    (head_ref.matter_id.as_deref(), head_ref.run_id.as_deref())
                }
                DeliveryTargetKind::StandaloneWorker | DeliveryTargetKind::MainChat => {
                    (None, head_ref.run_id.as_deref())
                }
            };
            let first_sender_kind = queued[0].sender_kind;
            db.execute(
                "INSERT INTO worker_deliveries(
                    delivery_id, scope, target_kind, target_id, matter_id, run_id, seq,
                    priority_rank, sender_kind, sender_ref, intent, body_text, body_sha256,
                    attachments_json, delivery_status, delivery_mode, target_epoch,
                    ack_unknown_risk, interrupt_requested, claim_owner, claim_lease_until,
                    version, created_at, updated_at
                 ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,'steer',?11,?12,?13,?14,?15,?16,0,?17,?18,?19,1,?20,?20)",
                params![
                    coalesced_delivery_id,
                    cmd.scope,
                    cmd.target_kind.as_str(),
                    cmd.target_id,
                    matter_id,
                    run_id,
                    next_seq,
                    next_rank,
                    first_sender_kind.as_str(),
                    sender_ref,
                    combined_text,
                    digest,
                    combined_attachments_json,
                    status,
                    mode.as_str(),
                    head_ref.current_epoch,
                    i64::from(*interrupt_current),
                    claim_owner,
                    lease_until,
                    cmd.now_ms,
                ],
            )?;
            for item in &queued {
                db.execute(
                    "UPDATE worker_deliveries
                     SET delivery_status='cancelled', coalesced_into_id=?2,
                         version=version+1, updated_at=?3
                     WHERE delivery_id=?1 AND delivery_status='queued'",
                    params![item.delivery_id, coalesced_delivery_id, cmd.now_ms],
                )?;
            }
            let updated_head = get_delivery_head(db, &cmd.scope, cmd.target_kind, &cmd.target_id)?;
            let created = get_delivery_by_id(db, coalesced_delivery_id)?;
            let _ = super::scheduler::bump_slot_revision(
                db,
                &cmd.scope,
                cmd.target_kind,
                &cmd.target_id,
                cmd.now_ms,
            )?;
            let expected_turn_id = updated_head.as_ref().and_then(|h| h.active_turn_id.clone());
            Ok(QueueActionOutcome::Applied {
                head: updated_head,
                affected: created,
                steer_live_ticket: steer_ticket,
                expected_turn_id,
                interrupt_requested: *interrupt_current,
                restored_text: None,
                restored_attachments_json: None,
                remaining_count: count_remaining(db)?,
            })
        }
    }
}

/// Fence expired claims for reconciliation. A lease deadline cannot prove
/// that a handed-off command was rejected before execution (ADR 177).
pub fn reclaim_expired_claimed_deliveries(
    db: &Connection,
    now_ms: i64,
) -> Result<Vec<WorkerDeliveryRow>> {
    version(db)?;
    if !super::has_v11_schema(db)? {
        return Ok(Vec::new());
    }
    let mut statement = db.prepare(
        "SELECT delivery_id FROM worker_deliveries
        WHERE delivery_status='claimed' AND claim_lease_until<=?1",
    )?;
    let ids = statement
        .query_map([now_ms], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for id in ids {
        let row = get_delivery_by_id(db, &id)?.ok_or(Error::Conflict)?;
        if !row.reserved_checkpoint(db)? {
            block_unconfirmed_delivery(db, &row, now_ms)?;
        }
    }
    // Expiration is not a negative dispatch receipt.
    Ok(Vec::new())
}

/// Insert an immutable `epoch >= 1` settlement record for a follow-up resumed run.
/// Idempotent on `(run_id, target_epoch)` when `evidence_digest` matches; returns
/// `Error::EvidenceConflict` if a conflicting digest is supplied for the same epoch.
pub fn insert_worker_epoch_result(
    db: &Connection,
    row: &WorkerEpochResultRow,
) -> Result<WorkerEpochResultRow> {
    if row.target_epoch < 1 || row.result_id.is_empty() || row.evidence_digest.is_empty() {
        return Err(Error::Invalid);
    }
    if let Some(existing) = db
        .query_row(
            "SELECT result_id, scope, matter_id, run_id, session_id, target_epoch, triggered_by,
                    source_delivery_ids_json, evidence_digest, execution_outcome,
                    report_artifact_path, report_artifact_sha256, delivery_mode, parent_notified, ended_at
             FROM worker_epoch_results
             WHERE run_id=?1 AND target_epoch=?2",
            params![row.run_id, row.target_epoch],
            read_epoch_result,
        )
        .optional()?
    {
        if existing.evidence_digest == row.evidence_digest {
            return Ok(existing);
        }
        return Err(Error::EvidenceConflict);
    }
    db.execute(
        "INSERT INTO worker_epoch_results(
            result_id, scope, matter_id, run_id, session_id, target_epoch, triggered_by,
            source_delivery_ids_json, evidence_digest, execution_outcome,
            report_artifact_path, report_artifact_sha256, delivery_mode, parent_notified, ended_at
         ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",
        params![
            row.result_id,
            row.scope,
            row.matter_id,
            row.run_id,
            row.session_id,
            row.target_epoch,
            row.triggered_by,
            row.source_delivery_ids_json,
            row.evidence_digest,
            row.execution_outcome,
            row.report_artifact_path,
            row.report_artifact_sha256,
            row.delivery_mode.as_str(),
            i64::from(row.parent_notified),
            row.ended_at,
        ],
    )?;
    if matches!(row.execution_outcome.as_str(), "cancelled" | "interrupted") {
        super::reconcile_stopped_worker(db, &row.scope, &row.run_id, row.ended_at)?;
    }
    Ok(row.clone())
}

pub fn mark_epoch_result_parent_notified(db: &Connection, result_id: &str) -> Result<bool> {
    let changed = db.execute(
        "UPDATE worker_epoch_results SET parent_notified=1 WHERE result_id=?1",
        [result_id],
    )?;
    Ok(changed == 1)
}

pub fn latest_epoch_result_for_run(
    db: &Connection,
    run_id: &str,
) -> Result<Option<WorkerEpochResultRow>> {
    version(db)?;
    if !super::has_v11_schema(db)? {
        return Ok(None);
    }
    Ok(db
        .query_row(
            "SELECT result_id, scope, matter_id, run_id, session_id, target_epoch, triggered_by,
                    source_delivery_ids_json, evidence_digest, execution_outcome,
                    report_artifact_path, report_artifact_sha256, delivery_mode, parent_notified, ended_at
             FROM worker_epoch_results
             WHERE run_id=?1
             ORDER BY target_epoch DESC, ended_at DESC
             LIMIT 1",
            [run_id],
            read_epoch_result,
        )
        .optional()?)
}

pub fn latest_epoch_result_for_matter(
    db: &Connection,
    scope: &str,
    matter_id: &str,
) -> Result<Option<WorkerEpochResultRow>> {
    version(db)?;
    if !super::has_v11_schema(db)? {
        return Ok(None);
    }
    Ok(db
        .query_row(
            "SELECT result_id, scope, matter_id, run_id, session_id, target_epoch, triggered_by,
                    source_delivery_ids_json, evidence_digest, execution_outcome,
                    report_artifact_path, report_artifact_sha256, delivery_mode, parent_notified, ended_at
             FROM worker_epoch_results
             WHERE scope=?1 AND matter_id=?2
             ORDER BY target_epoch DESC, ended_at DESC
             LIMIT 1",
            params![scope, matter_id],
            read_epoch_result,
        )
        .optional()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matter::v10::{Fence, MatterKernelV10, Operation, Run};

    fn seed_run(dir: &std::path::Path) -> (MatterKernelV10, String) {
        let mut k = MatterKernelV10::open_live(dir).unwrap();
        let bot = uuid::Uuid::new_v4().to_string();
        let logical = k
            .initialize_workspace(
                Fence {
                    workspace: "ws1",
                    owner: "host-1",
                    generation: 1,
                    now: 1_000,
                },
                60_000,
                &bot,
            )
            .unwrap();
        k.initialize_run(
            Operation {
                fence: Fence {
                    workspace: "ws1",
                    owner: "host-1",
                    generation: 1,
                    now: 1_000,
                },
                key: "init-r1",
            },
            &logical,
            Run {
                matter: "m1",
                run: "r1",
                epoch: 0,
                version: 1,
            },
            "s1",
            &json!({
                "deliveryContract": "research_report",
                "executionMode": "read_only",
                "isolation": "none"
            }),
            60_000,
        )
        .unwrap();
        (k, logical)
    }

    mod stopped;

    #[test]
    fn r46_peer_boundary_requires_matching_append_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let (k, _) = seed_run(dir.path());
        let db = k.db_ref();
        sync_delivery_head(
            db,
            &SyncHeadCmd {
                scope: "ws1".into(),
                target_kind: DeliveryTargetKind::MatterRun,
                target_id: "r1".into(),
                matter_id: Some("m1".into()),
                run_id: Some("r1".into()),
                session_id: Some("s1".into()),
                state: DeliveryHeadState::Running,
                engine_kind: DeliveryEngineKind::Peer,
                supports_mid_turn_steer: true,
                active_turn_id: Some("turn-1".into()),
                pending_approval: false,
                superseded_by_run_id: None,
                now_ms: 1_100,
            },
        )
        .unwrap();

        let cmd = EnqueueDeliveryCmd {
            delivery_id: "d1".into(),
            scope: "ws1".into(),
            target_kind: DeliveryTargetKind::MatterRun,
            target_id: "r1".into(),
            matter_id: Some("m1".into()),
            run_id: Some("r1".into()),
            session_id: Some("s1".into()),
            sender_kind: DeliverySenderKind::User,
            sender_ref: "owner:desktop".into(),
            intent: DeliveryIntent::Steer,
            body_text: "first queued".into(),
            attachments_json: "[]".into(),
            engine_kind: DeliveryEngineKind::Peer,
            supports_mid_turn_steer: true,
            ack_unknown_risk: false,
            interrupt_requested: false,
            write_mode: false,
            claim_owner: "host-1".into(),
            claim_ttl_ms: 30_000,
            now_ms: 1_200,
        };
        let EnqueueDeliveryOutcome::QueuedTurnBoundary { row, .. } =
            enqueue_or_resume_delivery(db, &cmd).unwrap()
        else {
            panic!("missing Peer boundary")
        };
        let ticket = boundary_handoff(db, &row, None, 1210).unwrap();
        assert_eq!(ticket.delivery_status, DeliveryStatus::Claimed);
        assert!(boundary_handoff(db, &row, None, 1211).is_err());
        assert!(boundary_handoff(db, &ticket, Some("other"), 1212).is_err());
        assert_eq!(
            get_delivery_by_id(db, "d1").unwrap().as_ref(),
            Some(&ticket)
        );
        let receipt = boundary_handoff(db, &ticket, Some("worker-input-d1"), 1213).unwrap();
        assert_eq!(receipt.delivery_status, DeliveryStatus::Delivered);
        assert_eq!(receipt.acked_turn_id.as_deref(), Some("worker-input-d1"));
        assert!(boundary_handoff(db, &ticket, Some("worker-input-d1"), 1214).is_err());
    }

    #[test]
    fn r46_live_steer_uncertainty_survives_expiry_and_blocks_advancement() {
        let dir = tempfile::tempdir().unwrap();
        let (k, _) = seed_run(dir.path());
        let db = k.db_ref();
        sync_delivery_head(
            db,
            &SyncHeadCmd {
                scope: "ws1".into(),
                target_kind: DeliveryTargetKind::MatterRun,
                target_id: "r1".into(),
                matter_id: Some("m1".into()),
                run_id: Some("r1".into()),
                session_id: Some("s1".into()),
                state: DeliveryHeadState::Running,
                engine_kind: DeliveryEngineKind::Codex,
                supports_mid_turn_steer: true,
                active_turn_id: Some("turn-1".into()),
                pending_approval: false,
                superseded_by_run_id: None,
                now_ms: 1_100,
            },
        )
        .unwrap();

        let mut cmd = EnqueueDeliveryCmd {
            delivery_id: "d1".into(),
            scope: "ws1".into(),
            target_kind: DeliveryTargetKind::MatterRun,
            target_id: "r1".into(),
            matter_id: Some("m1".into()),
            run_id: Some("r1".into()),
            session_id: Some("s1".into()),
            sender_kind: DeliverySenderKind::User,
            sender_ref: "owner:desktop".into(),
            intent: DeliveryIntent::Steer,
            body_text: "first queued".into(),
            attachments_json: "[]".into(),
            engine_kind: DeliveryEngineKind::Codex,
            supports_mid_turn_steer: true,
            ack_unknown_risk: false,
            interrupt_requested: false,
            write_mode: false,
            claim_owner: "host-1".into(),
            claim_ttl_ms: 30_000,
            now_ms: 1_200,
        };
        let EnqueueDeliveryOutcome::SteerLiveTicket {
            row,
            expected_turn_id,
            ..
        } = enqueue_or_resume_delivery(db, &cmd).unwrap()
        else {
            panic!("missing live ticket")
        };
        let advance = || {
            try_settle_or_continue(
                db,
                &SettleOrContinueCmd {
                    scope: "ws1".into(),
                    target_kind: DeliveryTargetKind::MatterRun,
                    target_id: "r1".into(),
                    claim_owner: "host-1".into(),
                    claim_ttl_ms: 30_000,
                    now_ms: 1300,
                    max_batch: 1,
                },
            )
        };
        assert!(advance().is_err());
        assert!(settle_steer(db, &row, Some("other-turn"), SteerReceipt::Accepted, 1210).is_err());
        settle_steer(
            db,
            &row,
            expected_turn_id.as_deref(),
            SteerReceipt::Unknown,
            1220,
        )
        .unwrap();
        assert!(
            settle_steer(
                db,
                &row,
                expected_turn_id.as_deref(),
                SteerReceipt::NotDispatched,
                1230
            )
            .is_err()
        );
        assert!(
            reclaim_expired_claimed_deliveries(db, 40_000)
                .unwrap()
                .is_empty()
        );
        assert_eq!(get_delivery_by_id(db, "d1").unwrap(), Some(row));
        assert!(advance().is_err());
        cmd.delivery_id = "d2".into();
        cmd.ack_unknown_risk = true;
        assert_eq!(
            enqueue_or_resume_delivery(db, &cmd).unwrap(),
            EnqueueDeliveryOutcome::EffectUnknownRequiresAck
        );
    }

    #[test]
    fn v11_enqueue_running_defaults_to_queue_and_settle_drains_fifo() {
        let dir = tempfile::tempdir().unwrap();
        let (k, _) = seed_run(dir.path());
        let db = k.db_ref();
        sync_delivery_head(
            db,
            &SyncHeadCmd {
                scope: "ws1".into(),
                target_kind: DeliveryTargetKind::MatterRun,
                target_id: "r1".into(),
                matter_id: Some("m1".into()),
                run_id: Some("r1".into()),
                session_id: Some("s1".into()),
                state: DeliveryHeadState::Running,
                engine_kind: DeliveryEngineKind::Codex,
                supports_mid_turn_steer: true,
                active_turn_id: Some("turn-1".into()),
                pending_approval: false,
                superseded_by_run_id: None,
                now_ms: 1_100,
            },
        )
        .unwrap();

        // Ordinary followup while running MUST enter queue tray (`QueuedForNextTurn`),
        // NOT jump ahead of the active turn.
        let o1 = enqueue_or_resume_delivery(
            db,
            &EnqueueDeliveryCmd {
                delivery_id: "d1".into(),
                scope: "ws1".into(),
                target_kind: DeliveryTargetKind::MatterRun,
                target_id: "r1".into(),
                matter_id: Some("m1".into()),
                run_id: Some("r1".into()),
                session_id: Some("s1".into()),
                sender_kind: DeliverySenderKind::User,
                sender_ref: "owner:desktop".into(),
                intent: DeliveryIntent::Followup,
                body_text: "first queued".into(),
                attachments_json: "[]".into(),
                engine_kind: DeliveryEngineKind::Codex,
                supports_mid_turn_steer: true,
                ack_unknown_risk: false,
                interrupt_requested: false,
                write_mode: false,
                claim_owner: "host-1".into(),
                claim_ttl_ms: 30_000,
                now_ms: 1_200,
            },
        )
        .unwrap();
        assert!(matches!(
            o1,
            EnqueueDeliveryOutcome::QueuedForNextTurn { .. }
        ));

        // Idempotent replay with same payload returns Deduped; conflicting body returns OperationConflict.
        let dup = enqueue_or_resume_delivery(
            db,
            &EnqueueDeliveryCmd {
                delivery_id: "d1".into(),
                scope: "ws1".into(),
                target_kind: DeliveryTargetKind::MatterRun,
                target_id: "r1".into(),
                matter_id: Some("m1".into()),
                run_id: Some("r1".into()),
                session_id: Some("s1".into()),
                sender_kind: DeliverySenderKind::User,
                sender_ref: "owner:desktop".into(),
                intent: DeliveryIntent::Followup,
                body_text: "first queued".into(),
                attachments_json: "[]".into(),
                engine_kind: DeliveryEngineKind::Codex,
                supports_mid_turn_steer: true,
                ack_unknown_risk: false,
                interrupt_requested: false,
                write_mode: false,
                claim_owner: "host-1".into(),
                claim_ttl_ms: 30_000,
                now_ms: 1_210,
            },
        )
        .unwrap();
        assert!(matches!(dup, EnqueueDeliveryOutcome::Deduped { .. }));

        let conflict = enqueue_or_resume_delivery(
            db,
            &EnqueueDeliveryCmd {
                delivery_id: "d1".into(),
                scope: "ws1".into(),
                target_kind: DeliveryTargetKind::MatterRun,
                target_id: "r1".into(),
                matter_id: Some("m1".into()),
                run_id: Some("r1".into()),
                session_id: Some("s1".into()),
                sender_kind: DeliverySenderKind::User,
                sender_ref: "owner:desktop".into(),
                intent: DeliveryIntent::Followup,
                body_text: "tampered".into(),
                attachments_json: "[]".into(),
                engine_kind: DeliveryEngineKind::Codex,
                supports_mid_turn_steer: true,
                ack_unknown_risk: false,
                interrupt_requested: false,
                write_mode: false,
                claim_owner: "host-1".into(),
                claim_ttl_ms: 30_000,
                now_ms: 1_220,
            },
        )
        .unwrap();
        assert_eq!(conflict, EnqueueDeliveryOutcome::OperationConflict);

        // try_settle_or_continue MUST claim d1 instead of writing a false settled state.
        let cont = try_settle_or_continue(
            db,
            &SettleOrContinueCmd {
                scope: "ws1".into(),
                target_kind: DeliveryTargetKind::MatterRun,
                target_id: "r1".into(),
                claim_owner: "host-1".into(),
                claim_ttl_ms: 30_000,
                now_ms: 1_300,
                max_batch: 1,
            },
        )
        .unwrap();
        match cont {
            SettleOrContinueOutcome::ContinueWithClaimed { claimed, head } => {
                assert_eq!(claimed.len(), 1);
                assert_eq!(claimed[0].delivery_id, "d1");
                assert_eq!(head.state, DeliveryHeadState::Running);
            }
            other => panic!("expected ContinueWithClaimed, got {other:?}"),
        }

        // Now queue is empty: try_settle_or_continue transitions atomically to Settled.
        let settled = try_settle_or_continue(
            db,
            &SettleOrContinueCmd {
                scope: "ws1".into(),
                target_kind: DeliveryTargetKind::MatterRun,
                target_id: "r1".into(),
                claim_owner: "host-1".into(),
                claim_ttl_ms: 30_000,
                now_ms: 1_400,
                max_batch: 1,
            },
        )
        .unwrap();
        assert!(matches!(
            settled,
            SettleOrContinueOutcome::Settled { head } if head.state == DeliveryHeadState::Settled
        ));

        // Followup on settled run atomically resumes in place with epoch = 1!
        let resumed = enqueue_or_resume_delivery(
            db,
            &EnqueueDeliveryCmd {
                delivery_id: "d2".into(),
                scope: "ws1".into(),
                target_kind: DeliveryTargetKind::MatterRun,
                target_id: "r1".into(),
                matter_id: Some("m1".into()),
                run_id: Some("r1".into()),
                session_id: Some("s1".into()),
                sender_kind: DeliverySenderKind::User,
                sender_ref: "owner:desktop".into(),
                intent: DeliveryIntent::Followup,
                body_text: "epoch 1 follow-up".into(),
                attachments_json: "[]".into(),
                engine_kind: DeliveryEngineKind::Codex,
                supports_mid_turn_steer: true,
                ack_unknown_risk: false,
                interrupt_requested: false,
                write_mode: false,
                claim_owner: "host-1".into(),
                claim_ttl_ms: 30_000,
                now_ms: 1_500,
            },
        )
        .unwrap();
        match resumed {
            EnqueueDeliveryOutcome::ResumedInPlaceClaimed {
                new_epoch,
                owner_reset_event_id,
                ..
            } => {
                assert_eq!(new_epoch, 1);
                assert!(owner_reset_event_id.is_some());
            }
            other => panic!("expected ResumedInPlaceClaimed, got {other:?}"),
        }

        // Epoch >= 1 result persists in worker_epoch_results and is immutable except parent_notified.
        let res_row = WorkerEpochResultRow {
            result_id: "res-e1".into(),
            scope: "ws1".into(),
            matter_id: "m1".into(),
            run_id: "r1".into(),
            session_id: "s1".into(),
            target_epoch: 1,
            triggered_by: "user_direct_followup".into(),
            source_delivery_ids_json: json!(["d2"]).to_string(),
            evidence_digest: "a".repeat(64),
            execution_outcome: "completed".into(),
            report_artifact_path: Some("runs/r1/epoch-1-report.md".into()),
            report_artifact_sha256: Some("b".repeat(64)),
            delivery_mode: DeliveryMode::ResumedInPlace,
            parent_notified: false,
            ended_at: 1_600,
        };
        insert_worker_epoch_result(db, &res_row).unwrap();
        assert!(mark_epoch_result_parent_notified(db, "res-e1").unwrap());
        assert!(
            db.execute(
                "UPDATE worker_epoch_results SET execution_outcome='failed' WHERE result_id='res-e1'",
                []
            )
            .is_err(),
            "frozen_worker_epoch_result trigger must block evidence mutation"
        );
    }

    #[test]
    fn v11_queue_actions_cas_withdraw_edit_delete_and_send_all_limits() {
        let dir = tempfile::tempdir().unwrap();
        let (k, _) = seed_run(dir.path());
        let db = k.db_ref();
        sync_delivery_head(
            db,
            &SyncHeadCmd {
                scope: "ws1".into(),
                target_kind: DeliveryTargetKind::MainChat,
                target_id: "conv-1".into(),
                matter_id: None,
                run_id: None,
                session_id: Some("conv-1".into()),
                state: DeliveryHeadState::Running,
                engine_kind: DeliveryEngineKind::ClaudeCode,
                supports_mid_turn_steer: false,
                active_turn_id: Some("t-1".into()),
                pending_approval: false,
                superseded_by_run_id: None,
                now_ms: 2_000,
            },
        )
        .unwrap();

        for (i, body) in ["first", "second", "third"].iter().enumerate() {
            let atts = if i == 1 {
                json!([{"id":"att-1","name":"shot.png","kind":"image"}]).to_string()
            } else {
                "[]".to_owned()
            };
            enqueue_or_resume_delivery(
                db,
                &EnqueueDeliveryCmd {
                    delivery_id: format!("q-{i}"),
                    scope: "ws1".into(),
                    target_kind: DeliveryTargetKind::MainChat,
                    target_id: "conv-1".into(),
                    matter_id: None,
                    run_id: None,
                    session_id: Some("conv-1".into()),
                    sender_kind: DeliverySenderKind::User,
                    sender_ref: "owner:desktop".into(),
                    intent: DeliveryIntent::Followup,
                    body_text: (*body).into(),
                    attachments_json: atts,
                    engine_kind: DeliveryEngineKind::ClaudeCode,
                    supports_mid_turn_steer: false,
                    ack_unknown_risk: false,
                    interrupt_requested: false,
                    write_mode: false,
                    claim_owner: "host-1".into(),
                    claim_ttl_ms: 30_000,
                    now_ms: 2_100 + i as i64,
                },
            )
            .unwrap();
        }
        assert_eq!(
            list_queued_deliveries(db, "ws1", DeliveryTargetKind::MainChat, "conv-1")
                .unwrap()
                .len(),
            3
        );

        // Withdraw q-1 to edit: restores text + attachment json losslessly!
        let wd = apply_queue_action(
            db,
            &QueueActionCmd {
                scope: "ws1".into(),
                target_kind: DeliveryTargetKind::MainChat,
                target_id: "conv-1".into(),
                claim_owner: "host-1".into(),
                claim_ttl_ms: 30_000,
                now_ms: 2_200,
                action: QueueActionKind::WithdrawToEdit {
                    delivery_id: "q-1".into(),
                    expected_version: 1,
                },
            },
        )
        .unwrap();
        match wd {
            QueueActionOutcome::Applied {
                restored_text,
                restored_attachments_json,
                remaining_count,
                ..
            } => {
                assert_eq!(restored_text.as_deref(), Some("second"));
                assert!(restored_attachments_json.unwrap().contains("shot.png"));
                assert_eq!(remaining_count, 2);
            }
            other => panic!("expected Applied, got {other:?}"),
        }

        // Second withdraw on already-cancelled q-1 returns AlreadyDispatched.
        let wd2 = apply_queue_action(
            db,
            &QueueActionCmd {
                scope: "ws1".into(),
                target_kind: DeliveryTargetKind::MainChat,
                target_id: "conv-1".into(),
                claim_owner: "host-1".into(),
                claim_ttl_ms: 30_000,
                now_ms: 2_210,
                action: QueueActionKind::WithdrawToEdit {
                    delivery_id: "q-1".into(),
                    expected_version: 1,
                },
            },
        )
        .unwrap();
        assert!(matches!(wd2, QueueActionOutcome::AlreadyDispatched { .. }));

        // SendAll coalesces remaining 2 items into 1.
        let sa = apply_queue_action(
            db,
            &QueueActionCmd {
                scope: "ws1".into(),
                target_kind: DeliveryTargetKind::MainChat,
                target_id: "conv-1".into(),
                claim_owner: "host-1".into(),
                claim_ttl_ms: 30_000,
                now_ms: 2_220,
                action: QueueActionKind::SendAll {
                    coalesced_delivery_id: "q-all".into(),
                    sender_ref: "owner:desktop".into(),
                    interrupt_current: false,
                },
            },
        )
        .unwrap();
        match sa {
            QueueActionOutcome::Applied {
                affected,
                remaining_count,
                ..
            } => {
                assert_eq!(remaining_count, 1);
                assert_eq!(affected.unwrap().body_text, "first\n\nthird");
            }
            other => panic!("expected Applied, got {other:?}"),
        }
    }

    #[test]
    fn v11_effect_unknown_blocks_write_mode_and_reclaim_respects_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let (k, _) = seed_run(dir.path());
        let db = k.db_ref();
        sync_delivery_head(
            db,
            &SyncHeadCmd {
                scope: "ws1".into(),
                target_kind: DeliveryTargetKind::MatterRun,
                target_id: "r1".into(),
                matter_id: Some("m1".into()),
                run_id: Some("r1".into()),
                session_id: Some("s1".into()),
                state: DeliveryHeadState::EffectUnknown,
                engine_kind: DeliveryEngineKind::ClaudeCode,
                supports_mid_turn_steer: false,
                active_turn_id: None,
                pending_approval: false,
                superseded_by_run_id: None,
                now_ms: 3_000,
            },
        )
        .unwrap();
        let blocked = enqueue_or_resume_delivery(
            db,
            &EnqueueDeliveryCmd {
                delivery_id: "d-unk".into(),
                scope: "ws1".into(),
                target_kind: DeliveryTargetKind::MatterRun,
                target_id: "r1".into(),
                matter_id: Some("m1".into()),
                run_id: Some("r1".into()),
                session_id: Some("s1".into()),
                sender_kind: DeliverySenderKind::ParentBot,
                sender_ref: "bot:1".into(),
                intent: DeliveryIntent::Followup,
                body_text: "continue".into(),
                attachments_json: "[]".into(),
                engine_kind: DeliveryEngineKind::ClaudeCode,
                supports_mid_turn_steer: false,
                ack_unknown_risk: false,
                interrupt_requested: false,
                write_mode: true,
                claim_owner: "host-1".into(),
                claim_ttl_ms: 30_000,
                now_ms: 3_100,
            },
        )
        .unwrap();
        assert_eq!(blocked, EnqueueDeliveryOutcome::EffectUnknownRequiresAck);
    }
}

#[cfg(test)]
mod main_chat_tests;
#[cfg(test)]
mod red_baseline_tests;

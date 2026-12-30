//! ADR 176 single-writer `TurnSchedulerActor` slot state machine & startup
//! reconciliation primitives on `matters.sqlite` v11.
//!
//! Guarantees:
//! - Foreground execution slot (`ExecutionSlotPhase`) is strictly orthogonal to
//!   background child workers (`BackgroundCoordSummary`).
//! - `finalize_and_advance` executes inside one `BEGIN IMMEDIATE` transaction so
//!   `(Idle, Auto, Queue > 0)` is mathematically unreachable (`INV-15`).
//! - `StoppedByUser` while `Queue > 0` transitions deterministically to
//!   `(Idle, PausedAfterStop)` and preserves queued messages until `ResumeQueue`
//!   or explicit `SendNow` (`INV-16`).

use crate::matter::v10::{Error, Result, version};
use crate::matter::v11::{
    DeliveryEngineKind, DeliveryHeadState, DeliveryTargetKind, SettleOrContinueCmd,
    SettleOrContinueOutcome, SyncHeadCmd, WorkerDeliveryHead, WorkerDeliveryRow,
    delivery::{
        check_erasure_fence, check_schema_and_v11_completeness, has_unclaimed_dual_retention,
    },
    get_delivery_head, has_active_foreground_attempt, sync_delivery_head, try_settle_or_continue,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionSlotPhase {
    #[default]
    Idle,
    Preparing,
    StreamingOrTools,
    AwaitingApproval,
    Stopping,
    RecoveryBlocked,
}

impl ExecutionSlotPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Preparing => "preparing",
            Self::StreamingOrTools => "streaming_or_tools",
            Self::AwaitingApproval => "awaiting_approval",
            Self::Stopping => "stopping",
            Self::RecoveryBlocked => "recovery_blocked",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "idle" => Ok(Self::Idle),
            "preparing" => Ok(Self::Preparing),
            "streaming_or_tools" => Ok(Self::StreamingOrTools),
            "awaiting_approval" => Ok(Self::AwaitingApproval),
            "stopping" => Ok(Self::Stopping),
            "recovery_blocked" => Ok(Self::RecoveryBlocked),
            _ => Err(Error::Invalid),
        }
    }

    pub fn is_busy(self) -> bool {
        matches!(
            self,
            Self::Preparing | Self::StreamingOrTools | Self::AwaitingApproval | Self::Stopping
        )
    }

    pub fn from_head_state(state: DeliveryHeadState) -> Self {
        match state {
            DeliveryHeadState::Running => Self::StreamingOrTools,
            DeliveryHeadState::WaitingQuestion => Self::AwaitingApproval,
            DeliveryHeadState::Stopping => Self::Stopping,
            DeliveryHeadState::EffectUnknown => Self::RecoveryBlocked,
            DeliveryHeadState::Idle
            | DeliveryHeadState::Settled
            | DeliveryHeadState::Superseded => Self::Idle,
        }
    }

    pub fn to_head_state(self, target_kind: DeliveryTargetKind) -> DeliveryHeadState {
        match self {
            Self::Idle => match target_kind {
                DeliveryTargetKind::MainChat => DeliveryHeadState::Idle,
                DeliveryTargetKind::MatterRun | DeliveryTargetKind::StandaloneWorker => {
                    DeliveryHeadState::Settled
                }
            },
            Self::Preparing | Self::StreamingOrTools => DeliveryHeadState::Running,
            Self::AwaitingApproval => DeliveryHeadState::Running,
            Self::Stopping => DeliveryHeadState::Stopping,
            Self::RecoveryBlocked => DeliveryHeadState::EffectUnknown,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum QueueDrainPolicy {
    #[default]
    Auto,
    PausedAfterStop,
    PausedAfterFailure,
}

impl QueueDrainPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::PausedAfterStop => "paused_after_stop",
            Self::PausedAfterFailure => "paused_after_failure",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "auto" => Ok(Self::Auto),
            "paused_after_stop" => Ok(Self::PausedAfterStop),
            "paused_after_failure" => Ok(Self::PausedAfterFailure),
            _ => Err(Error::Invalid),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BackgroundCoordSummary {
    pub active_workers: u32,
    pub ready_wakes: u32,
    pub pending_user_gates: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerSchedulerSlot {
    pub scope: String,
    pub target_kind: DeliveryTargetKind,
    pub target_id: String,
    pub slot_phase: ExecutionSlotPhase,
    pub active_turn_id: Option<String>,
    pub has_visible_text: bool,
    pub drain_policy: QueueDrainPolicy,
    pub pause_reason: Option<String>,
    pub owner_epoch: Option<String>,
    pub state_revision: i64,
    pub updated_at: i64,
}

impl WorkerSchedulerSlot {
    pub fn default_for(
        scope: &str,
        target_kind: DeliveryTargetKind,
        target_id: &str,
        head: Option<&WorkerDeliveryHead>,
    ) -> Self {
        let (slot_phase, active_turn_id, rev, updated_at) = match head {
            Some(h) => (
                ExecutionSlotPhase::from_head_state(h.state),
                h.active_turn_id.clone(),
                h.version.max(0),
                h.updated_at,
            ),
            None => (ExecutionSlotPhase::Idle, None, 0, 0),
        };
        Self {
            scope: scope.to_owned(),
            target_kind,
            target_id: target_id.to_owned(),
            slot_phase,
            active_turn_id,
            has_visible_text: false,
            drain_policy: QueueDrainPolicy::Auto,
            pause_reason: None,
            owner_epoch: None,
            state_revision: rev,
            updated_at,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectedSlotSnapshot {
    pub slot: WorkerSchedulerSlot,
    pub head: Option<WorkerDeliveryHead>,
    pub items: Vec<WorkerDeliveryRow>,
    pub background: BackgroundCoordSummary,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FinalizeTurnDisposition {
    Completed,
    StoppedByUser,
    Failed { code: String },
    EffectUnknown { code: String },
}

#[derive(Clone, Debug)]
pub struct FinalizeAndAdvanceCmd {
    pub scope: String,
    pub target_kind: DeliveryTargetKind,
    pub target_id: String,
    pub engine_kind: DeliveryEngineKind,
    pub supports_mid_turn_steer: bool,
    pub owner_epoch: String,
    pub claim_owner: String,
    pub claim_ttl_ms: i64,
    pub now_ms: i64,
    pub max_batch: usize,
    pub disposition: FinalizeTurnDisposition,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)]
pub enum FinalizeAndAdvanceOutcome {
    ClaimedNextUser {
        slot: WorkerSchedulerSlot,
        head: WorkerDeliveryHead,
        claimed: Vec<WorkerDeliveryRow>,
    },
    ReadyParentWake {
        slot: WorkerSchedulerSlot,
        head: Option<WorkerDeliveryHead>,
    },
    Idle {
        slot: WorkerSchedulerSlot,
        head: Option<WorkerDeliveryHead>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartupReconcileTarget {
    pub scope: String,
    pub target_kind: DeliveryTargetKind,
    pub target_id: String,
    pub queued_count: usize,
    pub drain_policy: QueueDrainPolicy,
    pub slot_phase: ExecutionSlotPhase,
}

const SLOT_COLS: &str = "scope, target_kind, target_id, slot_phase, active_turn_id, has_visible_text, drain_policy, pause_reason, owner_epoch, state_revision, updated_at";

fn read_slot_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<WorkerSchedulerSlot> {
    let target_kind_raw: String = row.get(1)?;
    let phase_raw: String = row.get(3)?;
    let policy_raw: String = row.get(6)?;
    Ok(WorkerSchedulerSlot {
        scope: row.get(0)?,
        target_kind: DeliveryTargetKind::parse(&target_kind_raw)
            .map_err(|_| rusqlite::Error::InvalidQuery)?,
        target_id: row.get(2)?,
        slot_phase: ExecutionSlotPhase::parse(&phase_raw)
            .map_err(|_| rusqlite::Error::InvalidQuery)?,
        active_turn_id: row.get(4)?,
        has_visible_text: row.get::<_, i64>(5)? != 0,
        drain_policy: QueueDrainPolicy::parse(&policy_raw)
            .map_err(|_| rusqlite::Error::InvalidQuery)?,
        pause_reason: row.get(7)?,
        owner_epoch: row.get(8)?,
        state_revision: row.get(9)?,
        updated_at: row.get(10)?,
    })
}

pub fn read_scheduler_slot(
    db: &Connection,
    scope: &str,
    target_kind: DeliveryTargetKind,
    target_id: &str,
) -> Result<WorkerSchedulerSlot> {
    version(db)?;
    let head = get_delivery_head(db, scope, target_kind, target_id)?;
    let has_v11 = super::has_v11_schema(db)?;
    if !has_v11 {
        return Ok(WorkerSchedulerSlot::default_for(
            scope,
            target_kind,
            target_id,
            head.as_ref(),
        ));
    }
    if !super::has_scheduler_slots_table(db)? {
        return Err(Error::Corrupt);
    }
    let sql = format!(
        "SELECT {SLOT_COLS} FROM worker_scheduler_slots WHERE scope=?1 AND target_kind=?2 AND target_id=?3"
    );
    if let Some(slot) = db
        .query_row(
            &sql,
            params![scope, target_kind.as_str(), target_id],
            read_slot_row,
        )
        .optional()?
    {
        return Ok(slot);
    }
    Ok(WorkerSchedulerSlot::default_for(
        scope,
        target_kind,
        target_id,
        head.as_ref(),
    ))
}

pub fn read_background_coord_summary(
    db: &Connection,
    scope: &str,
) -> Result<BackgroundCoordSummary> {
    version(db)?;
    if scope.is_empty() {
        return Ok(BackgroundCoordSummary::default());
    }
    let active_workers: i64 = db.query_row(
        "SELECT COUNT(*) FROM matter_runs WHERE scope=?1 AND state IN ('reserved','running','waiting','stopping')",
        [scope],
        |r| r.get(0),
    )?;
    let ready_wakes: i64 = db.query_row(
        "SELECT COUNT(*) FROM worker_mailbox wm
         JOIN matter_runs r ON r.run_id=wm.run_id AND r.epoch=wm.epoch
         WHERE r.scope=?1
           AND wm.kind IN ('settled','question','escalation')
           AND wm.state IN ('pending','leased')",
        [scope],
        |r| r.get(0),
    )?;
    let pending_user_gates: i64 = db.query_row(
        "SELECT COUNT(*) FROM decision_gates WHERE scope=?1 AND status='open'",
        [scope],
        |r| r.get(0),
    )?;
    Ok(BackgroundCoordSummary {
        active_workers: active_workers.max(0) as u32,
        ready_wakes: ready_wakes.max(0) as u32,
        pending_user_gates: pending_user_gates.max(0) as u32,
    })
}

pub fn has_ready_parent_wake(db: &Connection, scope: &str, now_ms: i64) -> Result<bool> {
    ready_parent_wake(db, scope, None, now_ms)
}

fn ready_parent_wake(
    db: &Connection,
    scope: &str,
    logical: Option<&str>,
    now_ms: i64,
) -> Result<bool> {
    version(db)?;
    if scope.is_empty() {
        return Ok(false);
    }
    let guard = MainChatGuard::mail_sql("wm", super::has_v11_schema(db)?);
    Ok(db
        .prepare(&format!(
            "SELECT 1 FROM worker_mailbox wm
         JOIN matter_runs r ON r.run_id=wm.run_id AND r.epoch=wm.epoch
         JOIN matters l ON l.scope=r.scope AND l.matter_id=wm.matter_id
         WHERE r.scope=?1 AND (?3 IS NULL OR l.logical_conversation_id=?3)
           AND wm.kind IN ('settled','question','escalation')
           AND wm.state='pending' AND wm.next_due_at<=?2 AND {guard}"
        ))?
        .exists(params![scope, now_ms, logical])?)
}

pub fn read_projected_slot_snapshot(
    db: &Connection,
    scope: &str,
    target_kind: DeliveryTargetKind,
    target_id: &str,
) -> Result<ProjectedSlotSnapshot> {
    let mut head = get_delivery_head(db, scope, target_kind, target_id)?;
    let mut slot = read_scheduler_slot(db, scope, target_kind, target_id)?;
    let items = super::delivery::projected_deliveries(db, scope, target_kind, target_id)?;
    if target_kind == DeliveryTargetKind::MatterRun
        && let Some(h) = head.as_mut()
    {
        super::stopped::project_missing_launch(db, h, &mut slot, &items)?;
    }
    let background = read_background_coord_summary(db, scope)?;
    Ok(ProjectedSlotSnapshot {
        slot,
        head,
        items,
        background,
    })
}

pub fn count_queued_for_target(
    db: &Connection,
    scope: &str,
    target_kind: DeliveryTargetKind,
    target_id: &str,
) -> Result<usize> {
    version(db)?;
    if !super::has_v11_schema(db)? {
        return Ok(0);
    }
    let n: i64 = db.query_row(
        "SELECT COUNT(*) FROM worker_deliveries
         WHERE scope=?1 AND target_kind=?2 AND target_id=?3 AND delivery_status='queued'",
        params![scope, target_kind.as_str(), target_id],
        |r| r.get(0),
    )?;
    Ok(n.max(0) as usize)
}

/// Correlated with the registered conversation (Input/UserPriority) or its
/// owning matter (Gate/ParentWake), aliased as l. Select before LIMIT, then
/// use exactly the same predicate in the writer's conditional update.
pub(in crate::matter) enum MainChatGuard {
    Input,
    UserPriority,
    Advance,
    ParentWake,
    Gate,
}

impl MainChatGuard {
    // Only settled mail enters the two-phase parent handoff. Worker
    // questions and escalations share the recovery fence with decisions.
    pub(in crate::matter) fn mail_sql(mail: &str, v11: bool) -> String {
        let wake = Self::ParentWake.sql(v11);
        let continuation = Self::Gate.sql(v11);
        format!(
            "(CASE WHEN {mail}.kind='settled' THEN ({wake})
            WHEN {mail}.kind IN ('question','escalation') THEN ({continuation}) ELSE 1 END)"
        )
    }

    // Both due-work statements bind their transaction clock at ?3.
    // The untimed queue-head reads have no authority to issue a lease.
    pub(in crate::matter) fn due_input_sql(v11: bool) -> String {
        let mut guard = Self::Input.sql(v11);
        if v11 {
            guard.push_str(&format!(
                " AND NOT EXISTS({PARENT_CLAIM} AND b.lease_until<=?3)"
            ));
        }
        guard
    }

    pub(in crate::matter) fn sql(self, v11: bool) -> String {
        let scope = match self {
            Self::Input | Self::UserPriority | Self::Advance => "l.workspace_id",
            Self::ParentWake | Self::Gate => "l.scope",
        };
        let mut guard = String::from(
            "NOT EXISTS(SELECT 1 FROM turn_attempts a
              WHERE a.logical_conversation_id=l.logical_conversation_id
                AND a.attempt_kind='foreground' AND a.state='effect_unknown')",
        );
        if matches!(self, Self::Input) {
            guard.push_str(
                " AND NOT EXISTS(SELECT 1 FROM turn_attempts busy
                WHERE busy.logical_conversation_id=l.logical_conversation_id
                  AND busy.state IN ('preparing','running'))",
            );
        }
        if !v11 {
            return guard;
        }
        // A gate continues an independent decision. It shares the recovery
        // fence but does not drain the user's paused queue.
        let phase = match self {
            Self::Gate | Self::Advance => "s.slot_phase='recovery_blocked'",
            Self::ParentWake => "s.drain_policy!='auto' OR s.slot_phase!='idle'",
            Self::Input => "s.drain_policy!='auto' OR s.slot_phase NOT IN ('idle','preparing')",
            Self::UserPriority => {
                "s.drain_policy!='auto' OR s.slot_phase IN ('stopping','recovery_blocked')"
            }
        };
        guard.push_str(&format!(
            " AND NOT EXISTS(SELECT 1 FROM worker_scheduler_slots s
            WHERE s.scope={scope} AND s.target_kind='main_chat'
              AND s.target_id=l.logical_conversation_id AND ({phase}))
            AND NOT EXISTS(SELECT 1 FROM worker_delivery_heads h
            WHERE h.scope={scope} AND h.target_kind='main_chat'
              AND h.target_id=l.logical_conversation_id AND h.state='effect_unknown')"
        ));
        if matches!(self, Self::Gate) {
            return guard;
        }
        guard.push_str(NO_HELD_FOREGROUND);
        if matches!(self, Self::Input) {
            // Only the original two-phase wake may use a reserved lane.
            // This also covers the interval before its input is enqueued.
            guard.push_str(&format!(
                " AND CASE WHEN EXISTS({BOUND_WAKE})
                THEN EXISTS({PARENT_CLAIM} AND EXISTS({BOUND_WAKE}
                  AND o.payload_json->>'sourceMatterId'=b.matter_id
                  AND o.payload_json->>'sourceMailboxRunId'=b.run_id
                  AND o.payload_json->>'sourceMailboxEpoch'=b.epoch
                  AND o.payload_json->>'sourceMailboxSeq'=b.seq
                  AND o.payload_json->>'sourceLeaseGeneration'=b.lease_generation
                  AND o.payload_json->>'sourceResultId'=r.result_id
                  AND o.payload_json->>'sourceResultVersion'=r.version)
                  AND EXISTS(SELECT 1 FROM workspace_writer w
                    WHERE w.workspace_id=m.scope AND w.owner=b.lease_owner))
                ELSE NOT EXISTS({PARENT_CLAIM}) END"
            ));
        } else {
            guard.push_str(&format!(" AND NOT EXISTS({PARENT_CLAIM})"));
        }
        if matches!(self, Self::Advance) {
            guard.push_str(
                " AND NOT EXISTS(SELECT 1 FROM turn_attempts busy
                WHERE busy.logical_conversation_id=l.logical_conversation_id
                  AND busy.attempt_kind='foreground' AND busy.state IN ('preparing','running'))",
            );
            return guard;
        }
        let tray = format!("EXISTS(SELECT 1 FROM worker_deliveries d
            WHERE d.scope={scope} AND d.target_kind='main_chat'
              AND d.target_id=l.logical_conversation_id AND d.delivery_status IN ('queued','claimed'))");
        let user = "EXISTS(SELECT 1 FROM turn_attempts a
            WHERE a.logical_conversation_id=l.logical_conversation_id
              AND a.attempt_kind='foreground' AND a.superseded_by_attempt_id IS NULL
              AND a.state IN ('queued','suspended','preparing','running')
              AND NOT EXISTS(SELECT 1 FROM timeline_outbox o
                  WHERE o.deterministic_message_id=a.input_ref AND o.target_logical_conversation_id=l.logical_conversation_id
                    AND o.payload_json->>'surface'='autonomous_wake'))";
        match self {
            Self::Input => guard.push_str(&format!(
                " AND NOT EXISTS(SELECT 1 FROM worker_deliveries d
                WHERE d.scope={scope} AND d.target_kind='main_chat'
                  AND d.target_id=l.logical_conversation_id AND d.delivery_status='claimed')"
            )),
            Self::UserPriority => guard.push_str(&format!(" AND ({tray} OR {user})")),
            Self::ParentWake => guard.push_str(&format!(" AND NOT ({tray} OR {user})")),
            Self::Gate | Self::Advance => unreachable!(),
        }
        guard
    }
}

const BOUND_WAKE: &str = "SELECT 1 FROM timeline_outbox o
    WHERE o.target_logical_conversation_id=l.logical_conversation_id
      AND o.deterministic_message_id=x.input_ref AND o.entity_kind='input' AND o.purpose='input'
      AND o.payload_json->>'surface'='autonomous_wake'
      AND (o.payload_json->>'sourceMailboxRunId' IS NOT NULL OR o.payload_json->>'sourceResultId' IS NOT NULL)";

// Only the original settled task-turn lease reserves this conversation.
// A worker notice, question or an independent finalization is not a wake.
const PARENT_CLAIM: &str = "SELECT 1 FROM matters m
    JOIN worker_mailbox b USING(matter_id)
    JOIN matter_results r USING(matter_id,run_id,epoch)
    WHERE m.logical_conversation_id=l.logical_conversation_id
      AND r.workspace_id=m.scope AND r.finalization_status='running'
      AND b.kind='settled' AND b.state='leased' AND EXISTS(
        SELECT 1 FROM matter_activities a WHERE a.matter_id=m.matter_id
          AND a.projection_kind='claim_task_turn' AND a.payload_json->>'ref'='settled'
          AND a.payload_json->>'runId'=b.run_id AND a.payload_json->>'epoch'=b.epoch
          AND a.payload_json->>'leaseGeneration'=b.lease_generation)";

pub(super) fn has_parent_claim(db: &Connection, scope: &str, logical: &str) -> Result<bool> {
    Ok(db
        .prepare(&format!(
            "SELECT 1 FROM logical_conversations l WHERE l.workspace_id=?1
         AND l.logical_conversation_id=?2 AND EXISTS({PARENT_CLAIM})"
        ))?
        .exists(params![scope, logical])?)
}

// A proved child handoff releases the foreground lane (ADR 176). A lone
// waiting_children marker without the corresponding immutable links does not.
const NO_HELD_FOREGROUND: &str = " AND NOT EXISTS(SELECT 1 FROM turn_attempts held
    WHERE held.logical_conversation_id=l.logical_conversation_id
      AND held.attempt_kind='foreground' AND held.superseded_by_attempt_id IS NULL
      AND (held.state='parked' OR (held.state='waiting_children' AND NOT EXISTS(
        SELECT 1 FROM foreground_children fc WHERE fc.attempt_id=held.attempt_id
          AND fc.logical_conversation_id=held.logical_conversation_id AND fc.input_id=held.input_id))))";

/// Already admitted inputs retain their timeline order. They must be run
/// before another tray handoff, and must survive a stop even with no tray.
fn admitted_backlog(db: &Connection, kind: DeliveryTargetKind, logical: &str) -> Result<bool> {
    Ok(kind == DeliveryTargetKind::MainChat
        && db
            .prepare(
                "SELECT 1 FROM turn_attempts WHERE logical_conversation_id=?1
         AND attempt_kind='foreground' AND superseded_by_attempt_id IS NULL
         AND state IN ('queued','suspended')",
            )?
            .exists([logical])?)
}

pub(in crate::matter) fn can_advance(db: &Connection, scope: &str, logical: &str) -> Result<bool> {
    let guard = MainChatGuard::Advance.sql(true);
    Ok(db
        .prepare(&format!(
            "SELECT 1 FROM logical_conversations l
         WHERE l.workspace_id=?1 AND l.logical_conversation_id=?2 AND {guard}"
        ))?
        .exists(params![scope, logical])?)
}

pub(in crate::matter) fn may_advance_tray(
    db: &Connection,
    scope: &str,
    logical: &str,
) -> Result<bool> {
    Ok(can_advance(db, scope, logical)?
        && !admitted_backlog(db, DeliveryTargetKind::MainChat, logical)?)
}

pub(in crate::matter) fn has_claim(db: &Connection, scope: &str, logical: &str) -> Result<bool> {
    Ok(db
        .prepare(
            "SELECT 1 FROM worker_deliveries WHERE scope=?1 AND target_kind='main_chat'
                    AND target_id=?2 AND delivery_status='claimed'",
        )?
        .exists(params![scope, logical])?)
}

pub fn has_auto_queued_main_chat_deliveries(db: &Connection, scope: &str) -> Result<bool> {
    version(db)?;
    if scope.is_empty() || !super::has_v11_schema(db)? {
        return Ok(false);
    }
    if !super::has_scheduler_slots_table(db)? {
        return Err(Error::Corrupt);
    }
    let guard = MainChatGuard::UserPriority.sql(true);
    Ok(db
        .prepare(&format!(
            "SELECT 1 FROM logical_conversations l WHERE l.workspace_id=?1 AND {guard}"
        ))?
        .exists([scope])?)
}

/// Startup skips empty, idle conversations. Only the fenced desktop decision
/// may transfer one, after the ordinary admission kernel has proved it idle.
/// Preserve the head, sequence, execution epoch and delivery history verbatim.
pub(in crate::matter) fn take_idle_main_chat_slot(
    db: &Connection,
    slot: &WorkerSchedulerSlot,
    owner_epoch: &str,
    now_ms: i64,
) -> Result<()> {
    let changed = db.execute(
        "UPDATE worker_scheduler_slots SET owner_epoch=?1, state_revision=state_revision+1,
             updated_at=?2 WHERE scope=?3 AND target_kind='main_chat' AND target_id=?4
             AND state_revision=?5 AND owner_epoch=?6 AND length(trim(owner_epoch))>0
             AND slot_phase='idle' AND active_turn_id IS NULL AND has_visible_text=0
             AND drain_policy='auto' AND pause_reason IS NULL",
        params![
            owner_epoch,
            now_ms,
            slot.scope,
            slot.target_id,
            slot.state_revision,
            slot.owner_epoch
        ],
    )?;
    if changed != 1 {
        return Err(Error::Fenced);
    }
    Ok(())
}

pub fn bump_slot_revision(
    db: &Connection,
    scope: &str,
    target_kind: DeliveryTargetKind,
    target_id: &str,
    now_ms: i64,
) -> Result<i64> {
    version(db)?;
    if !super::has_v11_schema(db)? {
        return Ok(0);
    }
    if !super::has_scheduler_slots_table(db)? {
        return Err(Error::Corrupt);
    }
    let existing = read_scheduler_slot(db, scope, target_kind, target_id)?;
    let next_rev = existing.state_revision.saturating_add(1).max(1);
    db.execute(
        "INSERT INTO worker_scheduler_slots(
            scope, target_kind, target_id, slot_phase, active_turn_id,
            has_visible_text, drain_policy, pause_reason, owner_epoch,
            state_revision, updated_at
         ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
         ON CONFLICT(scope, target_kind, target_id) DO UPDATE SET
            state_revision = worker_scheduler_slots.state_revision + 1,
            updated_at = excluded.updated_at",
        params![
            scope,
            target_kind.as_str(),
            target_id,
            existing.slot_phase.as_str(),
            existing.active_turn_id,
            i64::from(existing.has_visible_text),
            existing.drain_policy.as_str(),
            existing.pause_reason,
            existing.owner_epoch,
            next_rev,
            now_ms,
        ],
    )?;
    Ok(read_scheduler_slot(db, scope, target_kind, target_id)?.state_revision)
}

#[allow(clippy::too_many_arguments)]
pub fn set_slot_phase(
    db: &Connection,
    scope: &str,
    target_kind: DeliveryTargetKind,
    target_id: &str,
    phase: ExecutionSlotPhase,
    active_turn_id: Option<&str>,
    has_visible_text: Option<bool>,
    drain_policy_opt: Option<QueueDrainPolicy>,
    pause_reason_opt: Option<Option<&str>>,
    owner_epoch_opt: Option<&str>,
    engine_kind: DeliveryEngineKind,
    supports_mid_turn_steer: bool,
    now_ms: i64,
) -> Result<WorkerSchedulerSlot> {
    if scope.is_empty() || target_id.is_empty() {
        return Err(Error::Invalid);
    }
    let existing = read_scheduler_slot(db, scope, target_kind, target_id)?;
    if existing.slot_phase == ExecutionSlotPhase::RecoveryBlocked
        && phase != ExecutionSlotPhase::RecoveryBlocked
    {
        return Err(Error::Conflict);
    }
    // A direct send can announce its input placeholder after the due loop
    // already started or finished that attempt. Never rewind its model turn
    // or re-occupy a released lane. A retry owns its own unsuperseded row.
    if target_kind == DeliveryTargetKind::MainChat
        && phase == ExecutionSlotPhase::Preparing
        && let Some(input) = active_turn_id.and_then(|id| id.strip_prefix("input-"))
        && db.prepare(
            "SELECT 1 FROM turn_attempts WHERE logical_conversation_id=? AND input_id=?
             AND attempt_kind='foreground' AND superseded_by_attempt_id IS NULL
             AND (model_turn_id IS NOT NULL OR state IN ('answered','failed','cancelled','effect_unknown'))",
        )?.exists(params![target_id,input])?
    {
        return Err(Error::Fenced);
    }
    // A delayed activity edge can arrive after the next preparation.
    // A terminal predecessor cannot attach itself to its successor.
    if target_kind == DeliveryTargetKind::MainChat
        && phase.is_busy()
        && let Some(turn) = active_turn_id
        && existing.active_turn_id.as_deref() != Some(turn)
        && db
            .prepare(
                "SELECT 1 FROM turn_attempts WHERE logical_conversation_id=?1
            AND attempt_kind='foreground' AND model_turn_id=?2
            AND state IN ('answered','failed','cancelled','effect_unknown')",
            )?
            .exists(params![target_id, turn])?
    {
        return Err(Error::Fenced);
    }
    if target_kind == DeliveryTargetKind::MainChat
        && existing.slot_phase == ExecutionSlotPhase::Preparing
        && (matches!(phase, ExecutionSlotPhase::StreamingOrTools | ExecutionSlotPhase::AwaitingApproval)
            || (phase == ExecutionSlotPhase::Preparing && active_turn_id.is_some()))
        && db.prepare("SELECT 1 FROM worker_deliveries WHERE scope=?1 AND target_kind='main_chat'
              AND target_id=?2 AND delivery_status='claimed' AND delivery_mode IS NOT 'steered_live'")?
            .exists(params![scope,target_id])?
    {
        return Err(Error::Fenced);
    }
    if target_kind == DeliveryTargetKind::MainChat
        && phase == ExecutionSlotPhase::Stopping
        && (existing.active_turn_id.as_deref() != active_turn_id
            || existing
                .owner_epoch
                .as_deref()
                .is_some_and(|owner| Some(owner) != owner_epoch_opt))
    {
        return Err(Error::Fenced);
    }
    let next_rev = existing.state_revision.saturating_add(1).max(1);
    let next_visible = has_visible_text.unwrap_or(match phase {
        ExecutionSlotPhase::Idle | ExecutionSlotPhase::Preparing => false,
        _ => existing.has_visible_text,
    });
    let next_policy = drain_policy_opt.unwrap_or(existing.drain_policy);
    let next_pause = match pause_reason_opt {
        Some(v) => v.map(str::to_owned),
        None => existing.pause_reason.clone(),
    };
    let next_turn = active_turn_id.map(str::to_owned).or_else(|| match phase {
        ExecutionSlotPhase::Idle | ExecutionSlotPhase::RecoveryBlocked => None,
        ExecutionSlotPhase::Preparing if target_kind == DeliveryTargetKind::MainChat => None,
        _ => existing.active_turn_id.clone(),
    });
    let next_owner = owner_epoch_opt
        .map(str::to_owned)
        .or(existing.owner_epoch.clone());

    if super::has_scheduler_slots_table(db)? {
        db.execute(
            "INSERT INTO worker_scheduler_slots(
                scope, target_kind, target_id, slot_phase, active_turn_id,
                has_visible_text, drain_policy, pause_reason, owner_epoch,
                state_revision, updated_at
             ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
             ON CONFLICT(scope, target_kind, target_id) DO UPDATE SET
                slot_phase = excluded.slot_phase,
                active_turn_id = excluded.active_turn_id,
                has_visible_text = excluded.has_visible_text,
                drain_policy = excluded.drain_policy,
                pause_reason = excluded.pause_reason,
                owner_epoch = COALESCE(excluded.owner_epoch, worker_scheduler_slots.owner_epoch),
                state_revision = worker_scheduler_slots.state_revision + 1,
                updated_at = excluded.updated_at",
            params![
                scope,
                target_kind.as_str(),
                target_id,
                phase.as_str(),
                next_turn,
                i64::from(next_visible),
                next_policy.as_str(),
                next_pause,
                next_owner,
                next_rev,
                now_ms,
            ],
        )?;
    }

    if super::has_v11_schema(db)? {
        let head_state = phase.to_head_state(target_kind);
        let existing_head = get_delivery_head(db, scope, target_kind, target_id)?;
        let should_sync_head =
            existing_head.is_some() || target_kind == DeliveryTargetKind::MainChat;
        if should_sync_head {
            let matter_id = existing_head.as_ref().and_then(|h| h.matter_id.clone());
            let run_id = existing_head.as_ref().and_then(|h| h.run_id.clone());
            let session_id = existing_head
                .as_ref()
                .and_then(|h| h.session_id.clone())
                .or_else(|| {
                    (target_kind == DeliveryTargetKind::MainChat).then(|| target_id.to_owned())
                });
            sync_delivery_head(
                db,
                &SyncHeadCmd {
                    scope: scope.to_owned(),
                    target_kind,
                    target_id: target_id.to_owned(),
                    matter_id,
                    run_id,
                    session_id,
                    state: head_state,
                    engine_kind,
                    supports_mid_turn_steer,
                    active_turn_id: next_turn.clone(),
                    pending_approval: phase == ExecutionSlotPhase::AwaitingApproval,
                    superseded_by_run_id: None,
                    now_ms,
                },
            )?;
        }
    }

    read_scheduler_slot(db, scope, target_kind, target_id)
}

/// Edge-triggered update: sets `has_visible_text = true` (and `StreamingOrTools`)
/// ONLY on the `0 -> 1` edge while the slot is actively running, returning
/// `Ok(Some(slot))` when an observable state edge occurred.
pub fn mark_slot_visible_text(
    db: &Connection,
    scope: &str,
    target_kind: DeliveryTargetKind,
    target_id: &str,
    turn_id: Option<&str>,
    now_ms: i64,
) -> Result<Option<WorkerSchedulerSlot>> {
    version(db)?;
    if !super::has_v11_schema(db)? {
        return Ok(None);
    }
    if !super::has_scheduler_slots_table(db)? {
        return Err(Error::Corrupt);
    }
    let slot = read_scheduler_slot(db, scope, target_kind, target_id)?;
    if !slot.slot_phase.is_busy()
        || slot.has_visible_text
        || (target_kind == DeliveryTargetKind::MainChat
            && (turn_id.is_none() || slot.active_turn_id.as_deref() != turn_id))
    {
        return Ok(None);
    }
    let next_phase = if slot.slot_phase == ExecutionSlotPhase::Preparing {
        ExecutionSlotPhase::StreamingOrTools
    } else {
        slot.slot_phase
    };
    let next_turn = turn_id.map(str::to_owned).or(slot.active_turn_id.clone());
    let next_rev = slot.state_revision.saturating_add(1).max(1);
    db.execute(
        "INSERT INTO worker_scheduler_slots(
            scope, target_kind, target_id, slot_phase, active_turn_id,
            has_visible_text, drain_policy, pause_reason, owner_epoch,
            state_revision, updated_at
         ) VALUES(?1,?2,?3,?4,?5,1,?6,?7,?8,?9,?10)
         ON CONFLICT(scope, target_kind, target_id) DO UPDATE SET
            slot_phase = excluded.slot_phase,
            active_turn_id = COALESCE(excluded.active_turn_id, worker_scheduler_slots.active_turn_id),
            has_visible_text = 1,
            state_revision = worker_scheduler_slots.state_revision + 1,
            updated_at = excluded.updated_at",
        params![
            scope,
            target_kind.as_str(),
            target_id,
            next_phase.as_str(),
            next_turn,
            slot.drain_policy.as_str(),
            slot.pause_reason,
            slot.owner_epoch,
            next_rev,
            now_ms,
        ],
    )?;
    Ok(Some(read_scheduler_slot(
        db,
        scope,
        target_kind,
        target_id,
    )?))
}

/// Automatically restores `QueueDrainPolicy::Auto` when the user deletes or
/// withdraws the last item in a paused queue while the slot is idle.
pub fn reset_drain_policy_if_empty(
    db: &Connection,
    scope: &str,
    target_kind: DeliveryTargetKind,
    target_id: &str,
    now_ms: i64,
) -> Result<WorkerSchedulerSlot> {
    version(db)?;
    if !super::has_v11_schema(db)? {
        return read_scheduler_slot(db, scope, target_kind, target_id);
    }
    if !super::has_scheduler_slots_table(db)? {
        return Err(Error::Corrupt);
    }
    let remaining = count_queued_for_target(db, scope, target_kind, target_id)?;
    let slot = read_scheduler_slot(db, scope, target_kind, target_id)?;
    if remaining == 0
        && !db
            .prepare(
                "SELECT 1 FROM worker_deliveries WHERE scope=?1 AND target_kind=?2
            AND target_id=?3 AND delivery_status='claimed'",
            )?
            .exists(params![scope, target_kind.as_str(), target_id])?
        && !admitted_backlog(db, target_kind, target_id)?
        && slot.drain_policy != QueueDrainPolicy::Auto
        && slot.slot_phase != ExecutionSlotPhase::RecoveryBlocked
    {
        let next_rev = slot.state_revision.saturating_add(1).max(1);
        db.execute(
            "INSERT INTO worker_scheduler_slots(
                scope, target_kind, target_id, slot_phase, active_turn_id,
                has_visible_text, drain_policy, pause_reason, owner_epoch,
                state_revision, updated_at
             ) VALUES(?1,?2,?3,?4,?5,?6,'auto',NULL,?7,?8,?9)
             ON CONFLICT(scope, target_kind, target_id) DO UPDATE SET
                drain_policy = 'auto',
                pause_reason = NULL,
                state_revision = worker_scheduler_slots.state_revision + 1,
                updated_at = excluded.updated_at",
            params![
                scope,
                target_kind.as_str(),
                target_id,
                slot.slot_phase.as_str(),
                slot.active_turn_id,
                i64::from(slot.has_visible_text),
                slot.owner_epoch,
                next_rev,
                now_ms,
            ],
        )?;
    } else {
        let _ = bump_slot_revision(db, scope, target_kind, target_id, now_ms)?;
    }
    read_scheduler_slot(db, scope, target_kind, target_id)
}

/// A reconciled, indexed answer can outlive its final scheduler callback.
/// Both records must still point to this exact closed turn. The write
/// transaction also protects the slot and head versions during this check.
pub(in crate::matter) fn release_answered_turn(
    db: &Connection,
    scope: &str,
    logical: &str,
    turn: &str,
    now: i64,
) -> Result<()> {
    if !super::has_v11_schema(db)? || !super::has_scheduler_slots_table(db)? {
        return Ok(());
    }
    let kind = DeliveryTargetKind::MainChat;
    let slot = read_scheduler_slot(db, scope, kind, logical)?;
    if slot.slot_phase != ExecutionSlotPhase::StreamingOrTools
        || slot.active_turn_id.as_deref() != Some(turn)
        || slot.drain_policy != QueueDrainPolicy::Auto
        || slot.pause_reason.is_some()
        || !can_advance(db, scope, logical)?
        || has_claim(db, scope, logical)?
        || has_unclaimed_dual_retention(db, scope, logical)?
    {
        return Ok(());
    }
    let Some(head) = get_delivery_head(db, scope, kind, logical)? else {
        return Ok(());
    };
    if head.state != DeliveryHeadState::Running
        || head.active_turn_id.as_deref() != Some(turn)
        || head.pending_approval
    {
        return Ok(());
    }
    let backlog = count_queued_for_target(db, scope, kind, logical)? > 0
        || admitted_backlog(db, kind, logical)?;
    set_slot_phase(
        db,
        scope,
        kind,
        logical,
        ExecutionSlotPhase::Idle,
        None,
        Some(false),
        backlog.then_some(QueueDrainPolicy::PausedAfterFailure),
        backlog.then_some(Some("reviewed")),
        slot.owner_epoch.as_deref(),
        head.engine_kind,
        head.supports_mid_turn_steer,
        now,
    )?;
    Ok(())
}

/// Called only in the transaction that recorded an exact attempt proof or
/// owner decision. No queue admission, replay or implicit continuation.
pub(crate) fn settle_attempt_blocker(
    db: &Connection,
    scope: &str,
    logical: &str,
    attempt: &str,
    now: i64,
) -> Result<()> {
    version(db)?;
    if !super::has_v11_schema(db)? {
        return Ok(());
    }
    if !super::has_scheduler_slots_table(db)? {
        return Err(Error::Corrupt);
    }
    let kind = DeliveryTargetKind::MainChat;
    let slot = read_scheduler_slot(db, scope, kind, logical)?;
    if slot.slot_phase!=ExecutionSlotPhase::RecoveryBlocked ||
        slot.pause_reason.as_deref()!=Some(&format!("effect_unknown:{attempt}")) ||
        db.prepare("SELECT 1 FROM turn_attempts WHERE logical_conversation_id=?1 AND state='effect_unknown'
            UNION ALL SELECT 1 FROM worker_deliveries WHERE scope=?2 AND target_kind='main_chat' AND target_id=?1 AND delivery_status='claimed'")?.exists(params![logical,scope])? {
        return Ok(());
    }
    let head = get_delivery_head(db, scope, kind, logical)?.ok_or(Error::Conflict)?;
    if db.execute("UPDATE worker_scheduler_slots SET slot_phase='idle' WHERE scope=?1 AND target_kind='main_chat' AND target_id=?2 AND state_revision=?3 AND slot_phase='recovery_blocked'",params![scope,logical,slot.state_revision])?!=1 {return Err(Error::Conflict);}
    let empty = count_queued_for_target(db, scope, kind, logical)? == 0
        && !admitted_backlog(db, kind, logical)?;
    set_slot_phase(
        db,
        scope,
        kind,
        logical,
        ExecutionSlotPhase::Idle,
        None,
        Some(false),
        Some(if empty {
            QueueDrainPolicy::Auto
        } else {
            QueueDrainPolicy::PausedAfterFailure
        }),
        Some((!empty).then_some("reviewed")),
        slot.owner_epoch.as_deref(),
        head.engine_kind,
        head.supports_mid_turn_steer,
        now,
    )?;
    Ok(())
}

/// Explicitly resumes a paused queue (`QueueActionKind::ResumeQueue`).
pub fn resume_queue_policy(
    db: &Connection,
    scope: &str,
    target_kind: DeliveryTargetKind,
    target_id: &str,
    now_ms: i64,
) -> Result<WorkerSchedulerSlot> {
    version(db)?;
    if !super::has_v11_schema(db)? {
        return read_scheduler_slot(db, scope, target_kind, target_id);
    }
    if !super::has_scheduler_slots_table(db)? {
        return Err(Error::Corrupt);
    }
    let slot = read_scheduler_slot(db, scope, target_kind, target_id)?;
    if slot.slot_phase != ExecutionSlotPhase::Idle || slot.drain_policy == QueueDrainPolicy::Auto {
        return Err(Error::Conflict);
    }
    if target_kind == DeliveryTargetKind::MainChat
        && (!can_advance(db, scope, target_id)?
            || has_claim(db, scope, target_id)?
            || has_unclaimed_dual_retention(db, scope, target_id)?)
    {
        return Err(Error::Conflict);
    }
    let next_phase = slot.slot_phase;
    let next_policy = QueueDrainPolicy::Auto;
    let next_pause: Option<String> = None;
    let next_rev = slot.state_revision.saturating_add(1).max(1);
    db.execute(
        "INSERT INTO worker_scheduler_slots(
            scope, target_kind, target_id, slot_phase, active_turn_id,
            has_visible_text, drain_policy, pause_reason, owner_epoch,
            state_revision, updated_at
         ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
         ON CONFLICT(scope, target_kind, target_id) DO UPDATE SET
            drain_policy = excluded.drain_policy,
            pause_reason = excluded.pause_reason,
            state_revision = worker_scheduler_slots.state_revision + 1,
            updated_at = excluded.updated_at",
        params![
            scope,
            target_kind.as_str(),
            target_id,
            next_phase.as_str(),
            slot.active_turn_id,
            i64::from(slot.has_visible_text),
            next_policy.as_str(),
            next_pause,
            slot.owner_epoch,
            next_rev,
            now_ms,
        ],
    )?;
    read_scheduler_slot(db, scope, target_kind, target_id)
}

/// Atomic end-of-turn transition (ADR 176 §3.2):
/// MUST be invoked inside a single `BEGIN IMMEDIATE` transaction strictly AFTER
/// the finished turn has cleared its in-memory `ActiveTurnGuard` and persisted
/// its terminal attempt state.
///
/// Priority order when `drain_policy == Auto`:
/// 1. User explicit `SendNow` (`priority_rank >= 1000`, FIFO within rank)
/// 2. User queued follow-ups (`priority_rank = 0`, FIFO `seq ASC`)
/// 3. Ready background child wakes (`worker_mailbox` `pending` & `next_due_at <= now_ms`)
pub fn finalize_and_advance(
    db: &Connection,
    cmd: &FinalizeAndAdvanceCmd,
) -> Result<FinalizeAndAdvanceOutcome> {
    advance(db, cmd, false)
}

/// Only the transaction that just closed its exact attempt can settle
/// Preparing when a second admitted input is already waiting. An ambient
/// callback may instead be looking at its successor's reservation.
pub(in crate::matter) fn finalize_finished_attempt(
    db: &Connection,
    cmd: &FinalizeAndAdvanceCmd,
) -> Result<FinalizeAndAdvanceOutcome> {
    advance(db, cmd, true)
}

fn advance(
    db: &Connection,
    cmd: &FinalizeAndAdvanceCmd,
    finished_here: bool,
) -> Result<FinalizeAndAdvanceOutcome> {
    if !check_schema_and_v11_completeness(db)? {
        return Err(Error::Version(10));
    }
    if cmd.scope.is_empty() || cmd.target_id.is_empty() {
        return Err(Error::Invalid);
    }
    if cmd.target_kind == DeliveryTargetKind::MainChat
        && has_unclaimed_dual_retention(db, &cmd.scope, &cmd.target_id)?
    {
        // Preserve both anomalous rows untouched and refuse automatic advancement.
        return Err(Error::Conflict);
    }
    let existing = read_scheduler_slot(db, &cmd.scope, cmd.target_kind, &cmd.target_id)?;
    if existing.slot_phase == ExecutionSlotPhase::RecoveryBlocked {
        return Ok(FinalizeAndAdvanceOutcome::Idle {
            slot: existing,
            head: get_delivery_head(db, &cmd.scope, cmd.target_kind, &cmd.target_id)?,
        });
    }
    let main = cmd.target_kind == DeliveryTargetKind::MainChat;
    if main {
        // Daemon epochs are not claim IDs. Even a stop from the same daemon
        // cannot return a successor's claim. Only an exact ticket can do so.
        if existing.slot_phase.is_busy()
            && existing
                .owner_epoch
                .as_ref()
                .is_some_and(|epoch| epoch != &cmd.owner_epoch)
        {
            return Err(Error::Fenced);
        }
        if cmd.owner_epoch.trim().is_empty()
            || cmd.claim_owner != format!("main_chat:{}", cmd.owner_epoch)
        {
            return Err(Error::Fenced);
        }
        if !matches!(
            cmd.disposition,
            FinalizeTurnDisposition::EffectUnknown { .. }
        ) && has_claim(db, &cmd.scope, &cmd.target_id)?
        {
            return Err(Error::Conflict);
        }
    }
    let queued_count = count_queued_for_target(db, &cmd.scope, cmd.target_kind, &cmd.target_id)?;
    // Content integrity cannot be cleared by an ordinary resume command.
    if matches!(&cmd.disposition, FinalizeTurnDisposition::Failed{code} if matches!(code.as_str(),"HistoricalSourceUnavailable"|"TimelineFailed"|"TIMELINE_FAILED"|"timeline_failed"))
    {
        let slot = set_slot_phase(
            db,
            &cmd.scope,
            cmd.target_kind,
            &cmd.target_id,
            ExecutionSlotPhase::RecoveryBlocked,
            None,
            Some(false),
            Some(QueueDrainPolicy::PausedAfterFailure),
            Some(Some("HistoricalSourceUnavailable")),
            Some(&cmd.owner_epoch),
            cmd.engine_kind,
            cmd.supports_mid_turn_steer,
            cmd.now_ms,
        )?;
        return Ok(FinalizeAndAdvanceOutcome::Idle {
            slot,
            head: get_delivery_head(db, &cmd.scope, cmd.target_kind, &cmd.target_id)?,
        });
    }
    // EffectUnknown always halts auto-drain behind explicit recovery gate.
    if let FinalizeTurnDisposition::EffectUnknown { code } = &cmd.disposition {
        // A delayed finalizer can arrive after the timeline writer confirmed
        // that exact reply. It must not re-block this or a successor turn.
        if main && let Some(id)=code.strip_prefix("effect_unknown:")
            && db.prepare("SELECT 1 FROM turn_attempts a JOIN effect_proofs e ON e.attempt_id=a.attempt_id
                AND e.confirmed=1 AND e.evidence_ref=a.timeline_message_id AND e.operation_ref=a.idempotency_key
                JOIN logical_conversations l USING(logical_conversation_id)
                WHERE a.attempt_id=? AND a.logical_conversation_id=? AND l.workspace_id=? AND a.state='answered'")?
                .exists(params![id,cmd.target_id,cmd.scope])? {
            return Ok(FinalizeAndAdvanceOutcome::Idle{slot:existing,
                head:get_delivery_head(db,&cmd.scope,cmd.target_kind,&cmd.target_id)?});
        }
        let slot = set_slot_phase(
            db,
            &cmd.scope,
            cmd.target_kind,
            &cmd.target_id,
            ExecutionSlotPhase::RecoveryBlocked,
            None,
            Some(false),
            Some(QueueDrainPolicy::PausedAfterFailure),
            Some(Some(code.as_str())),
            Some(cmd.owner_epoch.as_str()),
            cmd.engine_kind,
            cmd.supports_mid_turn_steer,
            cmd.now_ms,
        )?;
        let head = get_delivery_head(db, &cmd.scope, cmd.target_kind, &cmd.target_id)?;
        return Ok(FinalizeAndAdvanceOutcome::Idle { slot, head });
    }

    let admitted = admitted_backlog(db, cmd.target_kind, &cmd.target_id)?;
    let pending = admitted || queued_count > 0;
    if main
        && (!can_advance(db, &cmd.scope, &cmd.target_id)?
            || (!finished_here && admitted && existing.slot_phase == ExecutionSlotPhase::Preparing))
    {
        return Err(Error::Conflict);
    }
    let effective_stopped = matches!(cmd.disposition, FinalizeTurnDisposition::StoppedByUser)
        || (matches!(cmd.disposition, FinalizeTurnDisposition::Completed)
            && existing.slot_phase == ExecutionSlotPhase::Stopping);

    let (next_policy, next_pause_reason): (QueueDrainPolicy, Option<String>) = if effective_stopped
    {
        if pending {
            (
                QueueDrainPolicy::PausedAfterStop,
                Some("stopped_by_user".to_owned()),
            )
        } else {
            (QueueDrainPolicy::Auto, None)
        }
    } else if let FinalizeTurnDisposition::Failed { code } = &cmd.disposition {
        if pending {
            (QueueDrainPolicy::PausedAfterFailure, Some(code.clone()))
        } else {
            (QueueDrainPolicy::Auto, None)
        }
    } else if !pending {
        (QueueDrainPolicy::Auto, None)
    } else {
        (existing.drain_policy, existing.pause_reason.clone())
    };

    // An already admitted input is owned by claim_queued_attempt. Do not
    // deduct a second ticket or wake a parent while that input is pending.
    if admitted && next_policy == QueueDrainPolicy::Auto {
        let slot = set_slot_phase(
            db,
            &cmd.scope,
            cmd.target_kind,
            &cmd.target_id,
            ExecutionSlotPhase::Preparing,
            None,
            Some(false),
            Some(next_policy),
            Some(None),
            Some(&cmd.owner_epoch),
            cmd.engine_kind,
            cmd.supports_mid_turn_steer,
            cmd.now_ms,
        )?;
        return Ok(FinalizeAndAdvanceOutcome::Idle {
            slot,
            head: get_delivery_head(db, &cmd.scope, cmd.target_kind, &cmd.target_id)?,
        });
    }

    // Branch 1: Auto policy with queued user messages -> atomically claim next
    // directly into `Preparing` WITHOUT emitting an illegal `(Idle, Auto, Queue > 0)` state!
    if next_policy == QueueDrainPolicy::Auto && queued_count > 0 {
        // Ensure a head row exists before calling `try_settle_or_continue`.
        if get_delivery_head(db, &cmd.scope, cmd.target_kind, &cmd.target_id)?.is_none() {
            let _ = sync_delivery_head(
                db,
                &SyncHeadCmd {
                    scope: cmd.scope.clone(),
                    target_kind: cmd.target_kind,
                    target_id: cmd.target_id.clone(),
                    matter_id: None,
                    run_id: None,
                    session_id: (cmd.target_kind == DeliveryTargetKind::MainChat)
                        .then(|| cmd.target_id.clone()),
                    state: DeliveryHeadState::Running,
                    engine_kind: cmd.engine_kind,
                    supports_mid_turn_steer: cmd.supports_mid_turn_steer,
                    active_turn_id: None,
                    pending_approval: false,
                    superseded_by_run_id: None,
                    now_ms: cmd.now_ms,
                },
            )?;
        }
        if let SettleOrContinueOutcome::ContinueWithClaimed { claimed, .. } =
            try_settle_or_continue(
                db,
                &SettleOrContinueCmd {
                    scope: cmd.scope.clone(),
                    target_kind: cmd.target_kind,
                    target_id: cmd.target_id.clone(),
                    claim_owner: cmd.claim_owner.clone(),
                    claim_ttl_ms: cmd.claim_ttl_ms,
                    now_ms: cmd.now_ms,
                    max_batch: cmd.max_batch,
                },
            )?
        {
            let slot = set_slot_phase(
                db,
                &cmd.scope,
                cmd.target_kind,
                &cmd.target_id,
                ExecutionSlotPhase::Preparing,
                None,
                Some(false),
                Some(QueueDrainPolicy::Auto),
                Some(None),
                Some(cmd.owner_epoch.as_str()),
                cmd.engine_kind,
                cmd.supports_mid_turn_steer,
                cmd.now_ms,
            )?;
            let fresh_head = get_delivery_head(db, &cmd.scope, cmd.target_kind, &cmd.target_id)?
                .ok_or(Error::Corrupt)?;
            return Ok(FinalizeAndAdvanceOutcome::ClaimedNextUser {
                slot,
                head: fresh_head,
                claimed,
            });
        }
        // A counted MainChat row cannot evaporate inside this write.
        if main {
            return Err(Error::Conflict);
        }
    }

    // Branch 2 & 3: Transition slot cleanly to `Idle`.
    let slot = set_slot_phase(
        db,
        &cmd.scope,
        cmd.target_kind,
        &cmd.target_id,
        ExecutionSlotPhase::Idle,
        None,
        Some(false),
        Some(next_policy),
        Some(next_pause_reason.as_deref()),
        Some(cmd.owner_epoch.as_str()),
        cmd.engine_kind,
        cmd.supports_mid_turn_steer,
        cmd.now_ms,
    )?;
    let head = get_delivery_head(db, &cmd.scope, cmd.target_kind, &cmd.target_id)?;

    // Priority 3: Only after user queue is empty (and drain_policy == Auto), signal
    // ready background child wakes so MainChat processes them deterministically.
    if next_policy == QueueDrainPolicy::Auto
        && queued_count == 0
        && cmd.target_kind == DeliveryTargetKind::MainChat
        && ready_parent_wake(db, &cmd.scope, Some(&cmd.target_id), cmd.now_ms)?
    {
        return Ok(FinalizeAndAdvanceOutcome::ReadyParentWake { slot, head });
    }

    Ok(FinalizeAndAdvanceOutcome::Idle { slot, head })
}

/// Single-transaction daemon startup reconciliation (ADR 176 §3.2 `E12`):
/// 1. Quarantines orphaned claims until delivery can be reconciled.
/// 2. Resets stale `running`/`stopping` MainChat heads & scheduler slots whose
///    `owner_epoch != current_owner_epoch` and which have no live foreground attempt.
/// 3. Returns all MainChat targets that are `(Idle, Auto, Queue > 0)` so the host
///    immediately advances them without relying on any polling timer!
pub fn reconcile_startup_slots(
    db: &Connection,
    scope_filter: Option<&str>,
    current_owner_epoch: &str,
    now_ms: i64,
) -> Result<Vec<StartupReconcileTarget>> {
    startup_slots(db, scope_filter, None, current_owner_epoch, now_ms)
}

pub(in crate::matter) fn startup_slots(
    db: &Connection,
    scope_filter: Option<&str>,
    logical_filter: Option<&str>,
    current_owner_epoch: &str,
    now_ms: i64,
) -> Result<Vec<StartupReconcileTarget>> {
    version(db)?;
    check_erasure_fence(db)?;
    if !super::has_v11_schema(db)? {
        return Ok(Vec::new());
    }
    if !super::has_scheduler_slots_table(db)? {
        return Err(Error::Corrupt);
    }
    super::stopped::recover_stopped_workers(db, scope_filter, now_ms)?;
    let expected_claim_prefix = format!("main_chat:{current_owner_epoch}");
    // Lease loss does not prove non-delivery. Preserve the original row
    // until independently reconciled. A legacy claim has no negative proof.
    // 2. Collect all MainChat targets with stale heads, stale slots, or queued rows.
    let mut candidates: std::collections::BTreeSet<(String, String)> =
        std::collections::BTreeSet::new();
    {
        let mut stmt = db.prepare(
            "SELECT scope, target_id FROM worker_delivery_heads
             WHERE target_kind='main_chat' AND (?1 IS NULL OR scope=?1)
               AND state IN ('running','stopping','waiting_question')",
        )?;
        for row in stmt.query_map([scope_filter], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })? {
            candidates.insert(row?);
        }
    }
    {
        let mut stmt = db.prepare(
            "SELECT DISTINCT scope, target_id FROM worker_deliveries
             WHERE target_kind='main_chat' AND (?1 IS NULL OR scope=?1)
               AND delivery_status IN ('queued','claimed')",
        )?;
        for row in stmt.query_map([scope_filter], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })? {
            candidates.insert(row?);
        }
    }
    if super::has_scheduler_slots_table(db)? {
        let mut stmt = db.prepare(
            "SELECT scope, target_id FROM worker_scheduler_slots
             WHERE target_kind='main_chat' AND (?1 IS NULL OR scope=?1)
               AND slot_phase != 'idle'
               AND COALESCE(owner_epoch, '') != ?2",
        )?;
        for row in stmt.query_map(params![scope_filter, current_owner_epoch], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })? {
            candidates.insert(row?);
        }
    }

    let mut drain_targets = Vec::new();
    for (scope, target_id) in candidates {
        if logical_filter.is_some_and(|logical| logical != target_id) {
            continue;
        }
        let head = get_delivery_head(db, &scope, DeliveryTargetKind::MainChat, &target_id)?;
        let slot = read_scheduler_slot(db, &scope, DeliveryTargetKind::MainChat, &target_id)?;
        let engine_kind = head
            .as_ref()
            .map_or(DeliveryEngineKind::Peer, |h| h.engine_kind);
        let supports_steer = head.as_ref().is_some_and(|h| h.supports_mid_turn_steer);

        let stale_claim=db.prepare("SELECT 1 FROM worker_deliveries WHERE scope=?1 AND target_kind='main_chat' AND target_id=?2 AND delivery_status='claimed' AND (claim_owner!=?3 OR claim_lease_until<=?4 OR ack_unknown_risk=1)")?.exists(params![scope,target_id,expected_claim_prefix,now_ms])?;
        let uncertain=db.prepare("SELECT 1 FROM turn_attempts a JOIN logical_conversations l USING(logical_conversation_id) WHERE l.workspace_id=?1 AND l.logical_conversation_id=?2 AND a.state='effect_unknown' AND a.superseded_by_attempt_id IS NULL AND a.attempt_kind='foreground'")?.exists(params![scope,target_id])?;
        if has_unclaimed_dual_retention(db, &scope, &target_id)? {
            // Preserve both anomalous rows untouched and never auto-drain.
            continue;
        }
        if slot.slot_phase == ExecutionSlotPhase::RecoveryBlocked
            && slot.owner_epoch.as_deref() == Some(current_owner_epoch)
            && slot.drain_policy == QueueDrainPolicy::PausedAfterFailure
        {
            continue;
        }
        if stale_claim
            || uncertain
            || head
                .as_ref()
                .is_some_and(|h| h.state == DeliveryHeadState::EffectUnknown)
            || slot.slot_phase == ExecutionSlotPhase::RecoveryBlocked
        {
            let _ = set_slot_phase(
                db,
                &scope,
                DeliveryTargetKind::MainChat,
                &target_id,
                ExecutionSlotPhase::RecoveryBlocked,
                None,
                Some(false),
                Some(QueueDrainPolicy::PausedAfterFailure),
                Some(slot.pause_reason.as_deref().or(Some("effect_unknown"))),
                Some(current_owner_epoch),
                engine_kind,
                supports_steer,
                now_ms,
            )?;
            continue;
        }

        // A different process cannot clear an outstanding approval or
        // resurrect a superseded target by resetting its head to Idle.
        if slot.slot_phase == ExecutionSlotPhase::AwaitingApproval
            || head
                .as_ref()
                .is_some_and(|h| h.pending_approval || h.superseded_by_run_id.is_some())
        {
            continue;
        }

        // Only reset if owned by a previous daemon epoch (or pre-r46 zombie head)
        // and there is no live foreground attempt.
        let owned_by_current = slot.owner_epoch.as_deref() == Some(current_owner_epoch);
        let active_fg = has_active_foreground_attempt(db, &scope, Some(&target_id))?;
        if owned_by_current && (slot.slot_phase.is_busy() || has_claim(db, &scope, &target_id)?) {
            continue;
        }
        let queued_count =
            count_queued_for_target(db, &scope, DeliveryTargetKind::MainChat, &target_id)?;
        let stopped = (slot.slot_phase == ExecutionSlotPhase::Stopping
            || head
                .as_ref()
                .is_some_and(|h| h.state == DeliveryHeadState::Stopping))
            && (queued_count > 0
                || admitted_backlog(db, DeliveryTargetKind::MainChat, &target_id)?);
        let updated_slot = if !active_fg && !owned_by_current {
            set_slot_phase(
                db,
                &scope,
                DeliveryTargetKind::MainChat,
                &target_id,
                ExecutionSlotPhase::Idle,
                None,
                Some(false),
                stopped.then_some(QueueDrainPolicy::PausedAfterStop),
                stopped.then_some(Some("stopped_by_user")),
                Some(current_owner_epoch),
                engine_kind,
                supports_steer,
                now_ms,
            )?
        } else {
            slot
        };

        if queued_count > 0
            && updated_slot.slot_phase == ExecutionSlotPhase::Idle
            && updated_slot.drain_policy == QueueDrainPolicy::Auto
            && may_advance_tray(db, &scope, &target_id)?
        {
            drain_targets.push(StartupReconcileTarget {
                scope,
                target_kind: DeliveryTargetKind::MainChat,
                target_id,
                queued_count,
                drain_policy: updated_slot.drain_policy,
                slot_phase: updated_slot.slot_phase,
            });
        }
    }

    Ok(drain_targets)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matter::v10::{Fence, MatterKernelV10, actor_for};
    use crate::matter::v11::{
        DeliveryIntent, DeliverySenderKind, EnqueueDeliveryCmd, QueueActionCmd, QueueActionKind,
    };

    #[test]
    fn r46_finalize_and_advance_stop_pauses_queue_resume_advances_and_priority_order() {
        let dir = tempfile::tempdir().unwrap();
        let mut k = MatterKernelV10::open_live(dir.path()).unwrap();
        let logical = k
            .initialize_workspace(
                Fence {
                    workspace: "ws-r46",
                    owner: "test-host",
                    generation: 1,
                    now: 1000,
                },
                60_000,
                "bot-r46",
            )
            .unwrap();
        drop(k);

        let actor = actor_for(dir.path()).unwrap();
        // 1. Mark MainChat Preparing, then enqueue 2 user follow-ups.
        let s1 = actor
            .set_slot_phase(
                "ws-r46".into(),
                DeliveryTargetKind::MainChat,
                logical.clone(),
                ExecutionSlotPhase::Preparing,
                Some("turn-1".into()),
                Some(false),
                None,
                None,
                Some("epoch-1".into()),
                DeliveryEngineKind::Acp,
                false,
                1010,
            )
            .unwrap();
        assert_eq!(s1.slot_phase, ExecutionSlotPhase::Preparing);
        assert!(s1.state_revision >= 1);

        let make_cmd = |id: &str, text: &str, now_ms: i64| EnqueueDeliveryCmd {
            delivery_id: id.into(),
            scope: "ws-r46".into(),
            target_kind: DeliveryTargetKind::MainChat,
            target_id: logical.clone(),
            matter_id: None,
            run_id: None,
            session_id: Some(logical.clone()),
            sender_kind: DeliverySenderKind::User,
            sender_ref: "owner:desktop".into(),
            intent: DeliveryIntent::Followup,
            body_text: text.into(),
            attachments_json: "[]".into(),
            engine_kind: DeliveryEngineKind::Acp,
            supports_mid_turn_steer: false,
            ack_unknown_risk: false,
            interrupt_requested: false,
            write_mode: false,
            claim_owner: "main_chat:epoch-1".into(),
            claim_ttl_ms: 60_000,
            now_ms,
        };
        assert!(
            actor
                .enqueue_main_chat_if_active(
                    make_cmd("q-1", "first", 1020),
                    Some(logical.clone()),
                    false
                )
                .unwrap()
                .is_some()
        );
        assert!(
            actor
                .enqueue_main_chat_if_active(
                    make_cmd("q-2", "second", 1030),
                    Some(logical.clone()),
                    false
                )
                .unwrap()
                .is_some()
        );

        // 2. User stops active turn -> MUST transition to (Idle, PausedAfterStop) preserving BOTH items!
        let stopped = actor
            .finalize_and_advance(FinalizeAndAdvanceCmd {
                scope: "ws-r46".into(),
                target_kind: DeliveryTargetKind::MainChat,
                target_id: logical.clone(),
                engine_kind: DeliveryEngineKind::Acp,
                supports_mid_turn_steer: false,
                owner_epoch: "epoch-1".into(),
                claim_owner: "main_chat:epoch-1".into(),
                claim_ttl_ms: 60_000,
                now_ms: 1040,
                max_batch: 1,
                disposition: FinalizeTurnDisposition::StoppedByUser,
            })
            .unwrap();
        let FinalizeAndAdvanceOutcome::Idle { slot, .. } = stopped else {
            panic!("StoppedByUser with queued items MUST pause in Idle, got {stopped:?}");
        };
        assert_eq!(slot.slot_phase, ExecutionSlotPhase::Idle);
        assert_eq!(slot.drain_policy, QueueDrainPolicy::PausedAfterStop);
        let snap = actor
            .read_projected_slot_snapshot("ws-r46", DeliveryTargetKind::MainChat, &logical)
            .unwrap();
        assert_eq!(snap.items.len(), 2);

        // 3. Promote q-2 via SendNow (Priority 1 >= 1000) & ResumeQueue -> q-2 MUST run before q-1!
        let _ = actor
            .apply_queue_action(QueueActionCmd {
                scope: "ws-r46".into(),
                target_kind: DeliveryTargetKind::MainChat,
                target_id: logical.clone(),
                claim_owner: "main_chat:epoch-1".into(),
                claim_ttl_ms: 60_000,
                now_ms: 1050,
                action: QueueActionKind::SendNow {
                    delivery_id: "q-2".into(),
                    expected_version: 1,
                    interrupt_current: false,
                },
            })
            .unwrap();
        let _ = actor
            .apply_queue_action(QueueActionCmd {
                scope: "ws-r46".into(),
                target_kind: DeliveryTargetKind::MainChat,
                target_id: logical.clone(),
                claim_owner: "main_chat:epoch-1".into(),
                claim_ttl_ms: 60_000,
                now_ms: 1060,
                action: QueueActionKind::ResumeQueue,
            })
            .unwrap();
        let advanced = actor
            .finalize_and_advance(FinalizeAndAdvanceCmd {
                scope: "ws-r46".into(),
                target_kind: DeliveryTargetKind::MainChat,
                target_id: logical.clone(),
                engine_kind: DeliveryEngineKind::Acp,
                supports_mid_turn_steer: false,
                owner_epoch: "epoch-1".into(),
                claim_owner: "main_chat:epoch-1".into(),
                claim_ttl_ms: 60_000,
                now_ms: 1070,
                max_batch: 1,
                disposition: FinalizeTurnDisposition::Completed,
            })
            .unwrap();
        let FinalizeAndAdvanceOutcome::ClaimedNextUser { slot, claimed, .. } = advanced else {
            panic!("ResumeQueue + finalize_and_advance MUST claim q-2, got {advanced:?}");
        };
        assert_eq!(slot.slot_phase, ExecutionSlotPhase::Preparing);
        assert_eq!(slot.drain_policy, QueueDrainPolicy::Auto);
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].delivery_id, "q-2");
        assert!(claimed[0].priority_rank >= 1000);
        let preparing = actor
            .read_projected_slot_snapshot("ws-r46", DeliveryTargetKind::MainChat, &logical)
            .unwrap();
        assert_eq!(preparing.items.len(), 2);
        assert_eq!(
            preparing
                .items
                .iter()
                .filter(|r| r.delivery_id == "q-2" && r.delivery_status.as_str() == "claimed")
                .count(),
            1
        );
        assert!(preparing.slot.state_revision > snap.slot.state_revision);

        // 4. Mark q-2 delivered; finish turn with Completed -> automatically claims q-1 (FIFO)!
        actor
            .mark_deliveries_delivered(
                vec!["q-2".into()],
                crate::matter::v11::DeliveryMode::QueuedForNextTurn,
                None,
                1080,
            )
            .unwrap();
        let next = actor
            .finalize_and_advance(FinalizeAndAdvanceCmd {
                scope: "ws-r46".into(),
                target_kind: DeliveryTargetKind::MainChat,
                target_id: logical.clone(),
                engine_kind: DeliveryEngineKind::Acp,
                supports_mid_turn_steer: false,
                owner_epoch: "epoch-1".into(),
                claim_owner: "main_chat:epoch-1".into(),
                claim_ttl_ms: 60_000,
                now_ms: 1090,
                max_batch: 1,
                disposition: FinalizeTurnDisposition::Completed,
            })
            .unwrap();
        let FinalizeAndAdvanceOutcome::ClaimedNextUser { claimed, .. } = next else {
            panic!("Completed turn MUST auto-claim remaining q-1, got {next:?}");
        };
        assert_eq!(claimed[0].delivery_id, "q-1");

        // 5. Mark q-1 delivered; finish turn -> cleanly Idle + Auto!
        actor
            .mark_deliveries_delivered(
                vec!["q-1".into()],
                crate::matter::v11::DeliveryMode::QueuedForNextTurn,
                None,
                1100,
            )
            .unwrap();
        let done = actor
            .finalize_and_advance(FinalizeAndAdvanceCmd {
                scope: "ws-r46".into(),
                target_kind: DeliveryTargetKind::MainChat,
                target_id: logical.clone(),
                engine_kind: DeliveryEngineKind::Acp,
                supports_mid_turn_steer: false,
                owner_epoch: "epoch-1".into(),
                claim_owner: "main_chat:epoch-1".into(),
                claim_ttl_ms: 60_000,
                now_ms: 1110,
                max_batch: 1,
                disposition: FinalizeTurnDisposition::Completed,
            })
            .unwrap();
        let FinalizeAndAdvanceOutcome::Idle { slot, .. } = done else {
            panic!("Empty queue finish MUST transition to Idle, got {done:?}");
        };
        assert_eq!(slot.slot_phase, ExecutionSlotPhase::Idle);
        assert_eq!(slot.drain_policy, QueueDrainPolicy::Auto);
    }

    #[test]
    fn r46_startup_reconcile_heals_zombie_running_head_and_returns_stuck_queue() {
        let dir = tempfile::tempdir().unwrap();
        let mut k = MatterKernelV10::open_live(dir.path()).unwrap();
        let logical = k
            .initialize_workspace(
                Fence {
                    workspace: "ws-heal",
                    owner: "old-host",
                    generation: 1,
                    now: 1000,
                },
                60_000,
                "bot-heal",
            )
            .unwrap();
        drop(k);

        let actor = actor_for(dir.path()).unwrap();
        // Simulate pre-r46 r45h stuck state: head=running (from dead daemon) + 1 queued item.
        actor
            .sync_delivery_head(SyncHeadCmd {
                scope: "ws-heal".into(),
                target_kind: DeliveryTargetKind::MainChat,
                target_id: logical.clone(),
                matter_id: None,
                run_id: None,
                session_id: Some(logical.clone()),
                state: DeliveryHeadState::Running,
                engine_kind: DeliveryEngineKind::Acp,
                supports_mid_turn_steer: false,
                active_turn_id: Some("dead-tick".into()),
                pending_approval: false,
                superseded_by_run_id: None,
                now_ms: 1010,
            })
            .unwrap();
        actor
            .enqueue_or_resume_delivery(EnqueueDeliveryCmd {
                delivery_id: "qmsg-stuck-1".into(),
                scope: "ws-heal".into(),
                target_kind: DeliveryTargetKind::MainChat,
                target_id: logical.clone(),
                matter_id: None,
                run_id: None,
                session_id: Some(logical.clone()),
                sender_kind: DeliverySenderKind::User,
                sender_ref: "owner:desktop".into(),
                intent: DeliveryIntent::Followup,
                body_text: "stuck while running".into(),
                attachments_json: "[]".into(),
                engine_kind: DeliveryEngineKind::Acp,
                supports_mid_turn_steer: false,
                ack_unknown_risk: false,
                interrupt_requested: false,
                write_mode: false,
                claim_owner: "old-host".into(),
                claim_ttl_ms: 60_000,
                now_ms: 1020,
            })
            .unwrap();

        // Daemon boots with new owner_epoch -> reconcile heals zombie head & returns stuck target!
        let targets = actor
            .reconcile_startup_slots(Some("ws-heal".into()), "host-new-boot".into(), 5000)
            .unwrap();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].target_id, logical);
        assert_eq!(targets[0].queued_count, 1);
        assert_eq!(targets[0].slot_phase, ExecutionSlotPhase::Idle);
        assert_eq!(targets[0].drain_policy, QueueDrainPolicy::Auto);
        let settle = |disposition, now_ms| {
            actor.finalize_and_advance(FinalizeAndAdvanceCmd {
                scope: "ws-heal".into(),
                target_kind: DeliveryTargetKind::MainChat,
                target_id: logical.clone(),
                engine_kind: DeliveryEngineKind::Acp,
                supports_mid_turn_steer: false,
                owner_epoch: "host-new-boot".into(),
                claim_owner: "main_chat:host-new-boot".into(),
                claim_ttl_ms: 60000,
                now_ms,
                max_batch: 1,
                disposition,
            })
        };
        let resume = |now_ms| {
            actor.apply_queue_action(QueueActionCmd {
                scope: "ws-heal".into(),
                target_kind: DeliveryTargetKind::MainChat,
                target_id: logical.clone(),
                claim_owner: "main_chat:host-new-boot".into(),
                claim_ttl_ms: 60000,
                now_ms,
                action: QueueActionKind::ResumeQueue,
            })
        };
        let read = || {
            actor
                .read_projected_slot_snapshot("ws-heal", DeliveryTargetKind::MainChat, &logical)
                .unwrap()
        };
        settle(
            FinalizeTurnDisposition::Failed {
                code: "PROCESS_EXITED".into(),
            },
            5010,
        )
        .unwrap();
        assert_eq!(
            read().slot.drain_policy,
            QueueDrainPolicy::PausedAfterFailure
        );
        assert!(
            actor
                .reconcile_startup_slots(Some("ws-heal".into()), "next-boot".into(), 5020)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            read().slot.drain_policy,
            QueueDrainPolicy::PausedAfterFailure
        );
        resume(5030).unwrap();
        settle(FinalizeTurnDisposition::Completed, 5040).unwrap();
        assert_eq!(read().items[0].delivery_status.as_str(), "claimed");
        assert!(
            actor
                .reconcile_startup_slots(Some("ws-heal".into()), "third-boot".into(), 5050)
                .unwrap()
                .is_empty()
        );
        let blocked = read();
        assert_eq!(blocked.slot.slot_phase, ExecutionSlotPhase::RecoveryBlocked);
        assert_eq!(blocked.items[0].delivery_status.as_str(), "claimed");
        assert!(resume(5060).is_err());
        assert_eq!(read().slot.slot_phase, ExecutionSlotPhase::RecoveryBlocked);
    }
}

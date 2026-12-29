//! Read one original desktop input without opening a writer, scheduling work,
//! or treating today's tray length as the result of that input.
use super::{ActorError, Durability, MatterActor, RoPool};
use crate::matter::v10::{Error, Result};
use crate::matter::v11::{self, DeliveryTargetKind, EnqueueDeliveryCmd, EnqueueDeliveryOutcome};
use rusqlite::{Connection, OptionalExtension, params};
use std::{path::Path, time::Instant};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QueueMeasure {
    pub state_revision: i64,
    pub queued: u32,
}

fn measure(
    db: &Connection,
    scope: &str,
    kind: DeliveryTargetKind,
    target: &str,
) -> Result<QueueMeasure> {
    // read_scheduler_slot may synthesize a default from a legacy head.
    // Such a head is not a versioned observation.
    let state_revision = db
        .query_row(
            "SELECT state_revision FROM worker_scheduler_slots
         WHERE scope=? AND target_kind=? AND target_id=? AND state_revision>0",
            params![scope, kind.as_str(), target],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(Error::Conflict)?;
    let n = v11::count_queued_for_target(db, scope, kind, target)?;
    Ok(QueueMeasure {
        state_revision,
        queued: u32::try_from(n).map_err(|_| Error::Corrupt)?,
    })
}

impl MatterActor {
    /// The legacy write envelope cannot represent an unsettled live command.
    /// Abort its savepoint before any externally visible claim or call.
    pub fn admit_main_chat_measured(
        &self,
        cmd: EnqueueDeliveryCmd,
        active: bool,
    ) -> std::result::Result<(EnqueueDeliveryOutcome, Option<QueueMeasure>), ActorError> {
        self.write(Durability::Strong, move |db| {
            use EnqueueDeliveryOutcome::*;
            let result =
                v11::admit_main_chat_delivery(db, &cmd, active).map_err(ActorError::from_kernel)?;
            let at_commit = match &result {
                QueuedForNextTurn { row, .. }
                | QueuedTurnBoundary { row, .. }
                | ResumedInPlaceClaimed { row, .. } => Some(
                    measure(db, &row.scope, row.target_kind, &row.target_id)
                        .map_err(ActorError::from_kernel)?,
                ),
                SteerLiveTicket { .. } => return Err(ActorError::from_kernel(Error::Fenced)),
                Deduped { .. }
                | EffectUnknownRequiresAck
                | SessionSuperseded { .. }
                | OperationConflict => None,
            };
            Ok(((result, at_commit), false))
        })
    }
}

/// V10/V11 have immutable input admissions but no original queue counts.
/// A missing observation never licenses a second submission.
#[derive(Debug, PartialEq, Eq)]
pub struct DesktopAdmission {
    pub attempt_id: String,
    pub current: Option<QueueMeasure>,
}

pub fn read_desktop_admission(
    home: &Path,
    workspace: String,
    registration: String,
    logical: String,
    input: String,
    deadline: Instant,
) -> Result<Option<DesktopAdmission>> {
    lookup(
        home,
        workspace,
        registration,
        logical,
        input,
        deadline,
        true,
    )
}

/// Narrower scope for callers authorized only for the original admission.
/// The desktop queue has its own read path and must not be joined implicitly.
pub fn read_original_attempt(
    home: &Path,
    workspace: String,
    registration: String,
    logical: String,
    input: String,
    deadline: Instant,
) -> Result<Option<String>> {
    Ok(lookup(
        home,
        workspace,
        registration,
        logical,
        input,
        deadline,
        false,
    )?
    .map(|r| r.attempt_id))
}

fn lookup(
    home: &Path,
    workspace: String,
    registration: String,
    logical: String,
    input: String,
    deadline: Instant,
    include_current: bool,
) -> Result<Option<DesktopAdmission>> {
    let deadline = crate::ReadDeadline::restrict(deadline);
    super::super::remaining(deadline)?;
    RoPool::route_until(home, deadline)?
        .run(deadline, move |k| {
            k.read_versioned(|k| {
                let db = &k.db;
                let full = v11::delivery::check_schema_and_v11_completeness(db)?;
                if !db
                    .prepare(
                        "SELECT 1 FROM logical_conversations
                WHERE workspace_id=? AND bot_id=? AND logical_conversation_id=?",
                    )?
                    .exists(params![workspace, registration, logical])?
                {
                    return Ok(None);
                }
                let Some(attempt_id) =
                    v11::delivery::desktop_admission_in_tx(db, &registration, &logical, &input)?
                else {
                    return Ok(None);
                };
                // An admission says nothing about external dispatch or receipt.
                // Do not disclose a different queue's count for an alias.
                let current = if include_current
                    && full
                    && db
                        .prepare(
                            "SELECT 1 FROM worker_scheduler_slots
                WHERE scope=? AND target_kind='main_chat' AND target_id=? AND state_revision>0",
                        )?
                        .exists(params![workspace, logical])?
                {
                    Some(measure(
                        db,
                        &workspace,
                        DeliveryTargetKind::MainChat,
                        &logical,
                    )?)
                } else {
                    None
                };
                Ok(Some(DesktopAdmission {
                    attempt_id,
                    current,
                }))
            })
            .map_err(ActorError::from_kernel)
        })
        .map_err(Into::into)
}

#[cfg(test)]
mod isolated;

/// Current projection only. A cold lookup must not start a writer or open
/// a migration path. Both projection and version come from the same WAL view.
pub fn read_current_queue(
    home: &Path,
    workspace: String,
    kind: DeliveryTargetKind,
    target: String,
) -> std::result::Result<v11::ProjectedSlotSnapshot, ActorError> {
    read_queue(home, workspace, kind, target, None)
}

pub fn read_scoped_desktop_queue(
    home: &Path,
    workspace: String,
    registration: String,
    logical: String,
) -> std::result::Result<v11::ProjectedSlotSnapshot, ActorError> {
    read_queue(
        home,
        workspace,
        DeliveryTargetKind::MainChat,
        logical,
        Some((registration, Coverage::Initial)),
    )
}

// A legacy edit can be displayed without proving the editor transfer.
// An actionable snapshot must additionally prove every subsequent change.
pub fn read_controlled_desktop_queue(
    home: &Path,
    workspace: String,
    registration: String,
    logical: String,
) -> std::result::Result<v11::ProjectedSlotSnapshot, ActorError> {
    read_queue(home, workspace, DeliveryTargetKind::MainChat, logical,
        Some((registration, Coverage::Tray)))
}

#[derive(Clone, Copy)]
enum Coverage { Initial, Tray }

fn read_queue(
    home: &Path,
    workspace: String,
    kind: DeliveryTargetKind,
    target: String,
    registration: Option<(String, Coverage)>,
) -> std::result::Result<v11::ProjectedSlotSnapshot, ActorError> {
    let until = crate::ReadDeadline::after(std::time::Duration::from_secs(5));
    RoPool::route_until(home,until)?.run(until, move |k| {
        k.read_versioned(|k| {
            if !v11::delivery::check_schema_and_v11_completeness(&k.db)? {
                return Err(Error::Conflict);
            }
            let mut projection = v11::read_projected_slot_snapshot(&k.db, &workspace, kind, &target)?;
            // An old head can synthesize a useful read-only display but cannot
            // supply a current scheduler revision or an actionable count.
            if !k.db.prepare("SELECT 1 FROM worker_scheduler_slots
                WHERE scope=? AND target_kind=? AND target_id=? AND state_revision=? AND state_revision>0")?
                .exists(params![workspace,kind.as_str(),target,projection.slot.state_revision])?
            {
                projection.slot.state_revision = 0;
            }
            if let Some((registration, coverage)) = &registration {
                decision::verify_rows(&k.db, registration, &projection, *coverage)?;
            }
            Ok(projection)
        }).map_err(ActorError::from_kernel)
    })
}

mod decision;
pub(in crate::matter) use decision::original_desktop_row;
pub(in crate::matter::v10) fn verify_tray_rows(
    db: &Connection,
    registration: &str,
    snap: &v11::ProjectedSlotSnapshot,
) -> Result<()> {
    decision::verify_rows(db, registration, snap, Coverage::Tray)
}
pub use decision::{QueueAnswer, QueueDecision, RefusalBasis, read_queue_answer};

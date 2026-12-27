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

fn measure(db: &Connection, scope: &str, kind: DeliveryTargetKind, target: &str) -> Result<QueueMeasure> {
    // read_scheduler_slot may synthesize a default from a legacy head.
    // Such a head is not a versioned observation.
    let state_revision = db.query_row(
        "SELECT state_revision FROM worker_scheduler_slots
         WHERE scope=? AND target_kind=? AND target_id=? AND state_revision>0",
        params![scope,kind.as_str(),target], |r| r.get(0),
    ).optional()?.ok_or(Error::Conflict)?;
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
            let result = v11::admit_main_chat_delivery(db, &cmd, active)
                .map_err(ActorError::from_kernel)?;
            let at_commit = match &result {
                QueuedForNextTurn { row, .. } | QueuedTurnBoundary { row, .. }
                | ResumedInPlaceClaimed { row, .. } => {
                    Some(measure(db, &row.scope, row.target_kind, &row.target_id)
                        .map_err(ActorError::from_kernel)?)
                }
                SteerLiveTicket { .. } => return Err(ActorError::from_kernel(Error::Fenced)),
                Deduped { .. } | EffectUnknownRequiresAck | SessionSuperseded { .. }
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
    let deadline = crate::ReadDeadline::restrict(deadline);
    super::super::remaining(deadline)?;
    RoPool::route(home)?.run(deadline, move |k| {
        k.read_versioned(|k| {
            let db = &k.db;
            let full = v11::check_schema_and_v11_completeness(db)?;
            if !db.prepare("SELECT 1 FROM logical_conversations
                WHERE workspace_id=? AND bot_id=? AND logical_conversation_id=?")?
                .exists(params![workspace,registration,logical])?
            {
                return Ok(None);
            }
            let Some(attempt_id) = v11::desktop_admission_in_tx(db, &registration, &logical, &input)?
            else {
                return Ok(None);
            };
            // An admission says nothing about external dispatch or receipt.
            // Do not disclose a different queue's count for an alias.
            let current = if full && db.prepare("SELECT 1 FROM worker_scheduler_slots
                WHERE scope=? AND target_kind='main_chat' AND target_id=? AND state_revision>0")?
                .exists(params![workspace,logical])?
            {
                Some(measure(db, &workspace, DeliveryTargetKind::MainChat, &logical)?)
            } else {
                None
            };
            Ok(Some(DesktopAdmission { attempt_id, current }))
        }).map_err(ActorError::from_kernel)
    }).map_err(Into::into)
}

#[cfg(test)]
mod isolated;

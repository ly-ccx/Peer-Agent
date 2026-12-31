//! The isolated scoped input path has a single message key: input_id is
//! delivery_id. Control rows are terminal observations, never execution tickets.
use super::*;
use crate::matter::v10::Fence;
use serde::{Deserialize, Serialize};
use v11::{DeliveryHeadState, ExecutionSlotPhase, MainChatAdmissionOutcome as Admission};

const METHOD: &str = "project.bot.submitInput";
const PRINCIPAL: &str = "owner:desktop";
const MAIN: DeliveryTargetKind = DeliveryTargetKind::MainChat;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum QueueAnswer {
    Refused {
        reason: String,
        basis: RefusalBasis,
    },
    Queued {
        seq: i64,
        version: i64,
        state_revision: i64,
        queued: u32,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum RefusalBasis {
    RecoveryBlocked,
    UnknownHead,
    UnknownForeground { attempt: String, version: i64 },
}

#[derive(Debug, PartialEq, Eq)]
pub enum QueueDecision {
    DirectEligible,
    /// A direct admission already owns this key. A read-only comparison
    /// against the full outbox is required. Never dispatch this operation.
    VerifyDirect,
    Committed(QueueAnswer),
    Replay(QueueAnswer),
    Conflict,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    registration: String,
    writer: String,
    generation: i64,
    owner_epoch: String,
    turn: Option<String>,
    head_version: i64,
    slot_revision: i64,
    answer: QueueAnswer,
}

#[derive(Clone)]
struct Input {
    workspace: String,
    registration: String,
    logical: String,
    operation: String,
}

impl Input {
    fn fingerprint(&self, body: &str, attachments: &str) -> String {
        v11::body_sha256_hex(
            &serde_json::json!([METHOD, self.logical, self.registration, body, attachments])
                .to_string(),
        )
    }

    fn lookup(&self, db: &Connection, fingerprint: Option<&str>) -> Result<Option<QueueDecision>> {
        if !v11::check_schema_and_v11_completeness(db)?
            || [
                &self.workspace,
                &self.registration,
                &self.logical,
                &self.operation,
            ]
            .iter()
            .any(|s| s.is_empty() || s.trim() != s.as_str())
            || !db
                .prepare(
                    "SELECT 1 FROM logical_conversations WHERE workspace_id=?
                   AND bot_id=? AND logical_conversation_id=?",
                )?
                .exists(params![self.workspace, self.registration, self.logical])?
        {
            return Err(Error::Fenced);
        }
        let prior = db
            .query_row(
                "SELECT method,subject_id,fingerprint,state,receipt_json
            FROM control_operations WHERE scope=? AND principal=? AND operation_id=?",
                params![self.workspace, PRINCIPAL, self.operation],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, Option<String>>(4)?,
                    ))
                },
            )
            .optional()?;
        let Some((method, target, hash, state, raw)) = prior else {
            return Ok(None);
        };
        if method != METHOD
            || target.as_ref() != Some(&self.logical)
            || state != "committed"
            || hash.len() != 64
            || !hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(Error::Fenced);
        }
        let r: Record = serde_json::from_str(&raw.ok_or(Error::Corrupt)?)?;
        if r.registration != self.registration
            || r.generation <= 0
            || r.writer.is_empty()
            || r.owner_epoch.is_empty()
            || r.slot_revision <= 0
            || r.head_version <= 0
        {
            return Err(Error::Fenced);
        }
        if fingerprint.is_some_and(|expected| expected != hash) {
            return Ok(Some(QueueDecision::Conflict));
        }
        // Never join the mutable head, slot or current message to reconstruct
        // the original answer. A later edit can invalidate custody independently.
        match &r.answer {
            QueueAnswer::Queued {
                seq,
                version,
                state_revision,
                queued,
            } if *seq > 0 && *version == 1 && *queued > 0 && *state_revision > r.slot_revision => {}
            QueueAnswer::Refused { reason, basis }
                if reason == "EFFECT_UNKNOWN_REQUIRES_ACK"
                    && !matches!(basis, RefusalBasis::UnknownForeground { attempt, version }
                    if attempt.is_empty() || *version <= 0) => {}
            _ => return Err(Error::Corrupt),
        }
        Ok(Some(QueueDecision::Replay(r.answer)))
    }
}

/// The caller separately verifies current profile/read authority. No live open,
/// writer lease, admission or advance on this path, including after restart.
pub fn read_queue_answer(
    home: &Path,
    workspace: String,
    registration: String,
    logical: String,
    operation: String,
    deadline: Instant,
) -> Result<Option<QueueAnswer>> {
    let input = Input {
        workspace,
        registration,
        logical,
        operation,
    };
    let deadline = crate::ReadDeadline::restrict(deadline);
    RoPool::route_until(home, deadline)?
        .run(deadline, move |k| {
            k.read_versioned(|k| match input.lookup(&k.db, None)? {
                Some(QueueDecision::Replay(answer)) => Ok(Some(answer)),
                None => Ok(None),
                _ => Err(Error::Corrupt),
            })
            .map_err(ActorError::from_kernel)
        })
        .map_err(Into::into)
}

#[derive(PartialEq, Eq)]
struct Original {
    generation: i64,
    head: Option<v11::WorkerDeliveryHead>,
    slot: v11::WorkerSchedulerSlot,
}

impl Input {
    fn original(&self, db: &Connection, owner: &str) -> Result<Original> {
        let generation = db
            .query_row(
                "SELECT generation FROM workspace_writer
            WHERE workspace_id=? AND owner=? AND mode='active' AND lease_until>?",
                params![self.workspace, owner, chrono::Utc::now().timestamp_millis()],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(Error::Fenced)?;
        Ok(Original {
            generation,
            head: v11::get_delivery_head(db, &self.workspace, MAIN, &self.logical)?,
            slot: v11::read_scheduler_slot(db, &self.workspace, MAIN, &self.logical)?,
        })
    }
}

impl MatterActor {
    /// The authenticated host selects this path for scoped desktop inputs.
    /// The caller supplies the original host and scheduler owner, never a
    /// replacement taken from the current writer at commit time.
    pub fn decide_desktop_queue(
        &self,
        cmd: EnqueueDeliveryCmd,
        registration: String,
        writer: String,
        owner_epoch: String,
        active: bool,
    ) -> std::result::Result<QueueDecision, ActorError> {
        if cmd.target_kind != MAIN
            || cmd.sender_ref != PRINCIPAL
            || cmd.sender_kind != v11::DeliverySenderKind::User
            || cmd.intent != v11::DeliveryIntent::Followup
            || cmd.session_id.as_ref() != Some(&cmd.target_id)
            || cmd.matter_id.is_some()
            || cmd.run_id.is_some()
            || cmd.ack_unknown_risk
            || cmd.interrupt_requested
            || cmd.write_mode
            || writer.is_empty()
            || owner_epoch.is_empty()
        {
            return Err(ActorError::from_kernel(Error::Invalid));
        }
        let input = Input {
            workspace: cmd.scope.clone(),
            registration,
            logical: cmd.target_id.clone(),
            operation: cmd.delivery_id.clone(),
        };
        let fingerprint = input.fingerprint(&cmd.body_text, &cmd.attachments_json);
        let before = self.observe({
            let input = input.clone();
            let fingerprint = fingerprint.clone();
            let writer = writer.clone();
            move |k| {
                Ok(match input.lookup(&k.db, Some(&fingerprint))? {
                    Some(reply) => Err(reply),
                    None => Ok(input.original(&k.db, &writer)?),
                })
            }
        })?;
        let original = match before {
            Err(reply) => return Ok(reply),
            Ok(o) => o,
        };
        self.write(Durability::Strong, move |db| {
            let decision = input
                .decide(
                    db,
                    &cmd,
                    &fingerprint,
                    &writer,
                    &owner_epoch,
                    active,
                    original,
                )
                .map_err(ActorError::from_kernel)?;
            Ok((decision, false))
        })
    }
}

impl Input {
    #[allow(clippy::too_many_arguments)]
    fn decide(
        &self,
        db: &Connection,
        cmd: &EnqueueDeliveryCmd,
        fingerprint: &str,
        writer: &str,
        owner_epoch: &str,
        active: bool,
        original: Original,
    ) -> Result<QueueDecision> {
        if let Some(reply) = self.lookup(db, Some(fingerprint))? {
            return Ok(reply);
        }
        if self.original(db, writer)? != original {
            return Err(Error::Fenced);
        }
        let fence = Fence {
            workspace: &self.workspace,
            owner: writer,
            generation: original.generation,
            now: chrono::Utc::now().timestamp_millis(),
        };
        fence.check(db)?;
        if v11::get_delivery_by_id(db, &self.operation)?.is_some() {
            return Err(Error::Conflict);
        }
        if db
            .prepare(
                "SELECT 1 FROM input_admissions WHERE input_id=? AND logical_conversation_id=?",
            )?
            .exists(params![self.operation, self.logical])?
        {
            return if v11::delivery::desktop_admission_in_tx(
                db,
                &self.registration,
                &self.logical,
                &self.operation,
            )?
            .is_some()
            {
                Ok(QueueDecision::VerifyDirect)
            } else {
                Err(Error::Conflict)
            };
        }
        let slot = &original.slot;
        let takeover = original.head.is_some() && slot.owner_epoch.as_deref() != Some(owner_epoch);
        if original.head.is_some() && slot.state_revision <= 0 {
            return Err(Error::Fenced);
        }
        if let Some(h) = &original.head
            && (h.state == DeliveryHeadState::Superseded
                || (h.state != DeliveryHeadState::EffectUnknown
                    && h.state != slot.slot_phase.to_head_state(MAIN))
                || h.session_id.as_ref() != Some(&self.logical)
                || h.engine_kind != cmd.engine_kind
                || h.supports_mid_turn_steer != cmd.supports_mid_turn_steer
                || h.active_turn_id != slot.active_turn_id
                || h.pending_approval != (slot.slot_phase == ExecutionSlotPhase::AwaitingApproval))
        {
            return Err(Error::Fenced);
        }
        // D10 is evaluated before D12 mutates a head. All unexpected
        // outcomes abort this item, including a missing association.
        let decision = v11::decide_and_apply(
            db,
            v11::MainChatDecisionMode::TrayIfActiveOrEnqueue {
                cmd,
                logical_hint: Some(&self.logical),
                hint_active_in_memory: active,
                require_idle: takeover,
            },
        )?;
        if takeover {
            let head = original.head.as_ref().ok_or(Error::Fenced)?;
            if head.state != DeliveryHeadState::Idle
                || head.version <= 0
                || head.run_id.is_some()
                || head.matter_id.is_some()
                || head.superseded_by_run_id.is_some()
                || !matches!(&decision, Admission::IdleDirectEligible { canonical_logical, bot_id }
                    if canonical_logical == &self.logical && bot_id == &self.registration)
            {
                return Err(Error::Fenced);
            }
            let now = chrono::Utc::now().timestamp_millis();
            Fence { now, ..fence }.check(db)?;
            v11::take_idle_main_chat_slot(db, slot, owner_epoch, now)?;
        }
        if matches!(decision, Admission::IdleDirectEligible { .. }) {
            return Ok(QueueDecision::DirectEligible);
        }
        let head = original.head.as_ref().ok_or(Error::Fenced)?;
        let answer = match decision {
            Admission::Blocked { .. } => {
                let basis = if slot.slot_phase == ExecutionSlotPhase::RecoveryBlocked {
                    RefusalBasis::RecoveryBlocked
                } else if head.state == DeliveryHeadState::EffectUnknown {
                    RefusalBasis::UnknownHead
                } else {
                    db.query_row(
                        "SELECT attempt_id,version FROM turn_attempts
                                WHERE logical_conversation_id=? AND attempt_kind='foreground'
                                AND superseded_by_attempt_id IS NULL AND state='effect_unknown'
                                ORDER BY attempt_id LIMIT 1",
                        [&self.logical],
                        |r| {
                            Ok(RefusalBasis::UnknownForeground {
                                attempt: r.get(0)?,
                                version: r.get(1)?,
                            })
                        },
                    )?
                };
                QueueAnswer::Refused {
                    reason: "EFFECT_UNKNOWN_REQUIRES_ACK".into(),
                    basis,
                }
            }
            Admission::QueuedTray {
                outcome,
                slot_revision,
            } => {
                let row = match *outcome {
                    EnqueueDeliveryOutcome::QueuedForNextTurn { row, .. }
                    | EnqueueDeliveryOutcome::QueuedTurnBoundary { row, .. } => row,
                    _ => return Err(Error::Fenced),
                };
                let count = measure(db, &cmd.scope, MAIN, &cmd.target_id)?;
                if row.delivery_id != self.operation
                    || row.version != 1
                    || row.seq != head.next_seq
                    || row.delivery_status != v11::DeliveryStatus::Queued
                    || count.state_revision != slot_revision
                    || slot_revision <= slot.state_revision
                    || count.queued == 0
                {
                    return Err(Error::Corrupt);
                }
                QueueAnswer::Queued {
                    seq: row.seq,
                    version: row.version,
                    state_revision: slot_revision,
                    queued: count.queued,
                }
            }
            _ => return Err(Error::Conflict),
        };
        let receipt = serde_json::to_string(&Record {
            registration: self.registration.clone(),
            writer: writer.to_owned(),
            generation: original.generation,
            owner_epoch: owner_epoch.to_owned(),
            turn: slot.active_turn_id.clone(),
            head_version: head.version,
            slot_revision: slot.state_revision,
            answer: answer.clone(),
        })?;
        let now = chrono::Utc::now().timestamp_millis();
        let inserted = db.execute(
            "INSERT INTO control_operations(scope,principal,operation_id,method,fingerprint,
                state,subject_id,receipt_json,updated_at_ms) VALUES(?,?,?,?,?,'committed',?,?,?)",
            params![
                self.workspace,
                PRINCIPAL,
                self.operation,
                METHOD,
                fingerprint,
                self.logical,
                receipt,
                now
            ],
        )?;
        if inserted != 1 {
            return Err(Error::Corrupt);
        }
        Fence { now, ..fence }.advance(db)?;
        Ok(QueueDecision::Committed(answer))
    }
}

// Any original queued row on this scoped list could be used as custody
// evidence. Fail closed if the same WAL snapshot cannot substantiate it.
pub(super) fn verify_rows(
    db: &Connection,
    registration: &str,
    snap: &v11::ProjectedSlotSnapshot,
    coverage: super::Coverage,
) -> Result<()> {
    if !db
        .prepare(
            "SELECT 1 FROM logical_conversations WHERE workspace_id=?
                   AND bot_id=? AND logical_conversation_id=?",
        )?
        .exists(params![snap.slot.scope, registration, snap.slot.target_id])?
    {
        return Err(Error::Fenced);
    }
    let changes = match coverage {
        super::Coverage::Initial => None,
        super::Coverage::Tray => Some(crate::matter::v10::queue_control::History::read(
            db, &snap.slot.scope, MAIN, &snap.slot.target_id, registration,
        ).map_err(|_| Error::Fenced)?),
    };
    for row in snap
        .items
        .iter()
        .filter(|r| matches!(r.delivery_status, v11::DeliveryStatus::Queued | v11::DeliveryStatus::Claimed))
    {
        if let Some(ref history) = changes {
            history.version(row).map_err(|_| Error::Fenced)?;
        } else if row.version != 1 || row.delivery_status != v11::DeliveryStatus::Queued {
            continue;
        }
        if !original_desktop_row(db, registration, row, snap.slot.state_revision)? {
            return Err(Error::Fenced);
        }
    }
    Ok(())
}

// Membership in a legacy tray is not a receipt for a scoped desktop submit.
// This proof has to come from the same transaction as the actual claim.
pub(in crate::matter) fn original_desktop_row(
    db: &Connection,
    registration: &str,
    row: &v11::WorkerDeliveryRow,
    revision: i64,
) -> Result<bool> {
    if row.target_kind != MAIN
        || row.sender_ref != PRINCIPAL
        || row.sender_kind != v11::DeliverySenderKind::User
        || row.intent != v11::DeliveryIntent::Followup
        || row.body_sha256 != v11::body_sha256_hex(&row.body_text)
    {
        return Ok(false);
    }
    let input = Input {
        workspace: row.scope.clone(),
        registration: registration.into(),
        logical: row.target_id.clone(),
        operation: row.delivery_id.clone(),
    };
    let fingerprint = input.fingerprint(&row.body_text, &row.attachments_json);
    Ok(matches!(input.lookup(db, Some(&fingerprint))?,
        Some(QueueDecision::Replay(QueueAnswer::Queued {seq, version: 1, state_revision, ..}))
            if seq == row.seq && state_revision <= revision))
}

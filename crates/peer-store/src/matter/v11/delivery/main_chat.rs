//! Single-transaction MainChat admission decision core (ADR 180 S1 / D01–D14).
//!
//! All MainChat Store write entry points (`enqueue_main_chat_if_active`,
//! `admit_main_chat_delivery`, `MatterKernelV10::admit_delivery`, and the
//! unified `admit_main_chat_in_tx` / `MatterKernelV10::admit_main_chat`) share
//! this single authoritative decision engine inside the caller's `BEGIN IMMEDIATE`
//! transaction on `MatterActor`'s single writer connection.

use super::{
    DeliveryEngineKind, DeliveryHeadState, DeliveryIntent, DeliverySenderKind, DeliveryStatus,
    DeliveryTargetKind, EnqueueDeliveryCmd, EnqueueDeliveryOutcome, MAX_DELIVERY_BODY_BYTES,
    SyncHeadCmd, WorkerDeliveryHead, WorkerDeliveryRow, body_sha256_hex, get_delivery_by_id,
    get_delivery_head, has_unconfirmed_handoff, insert_fresh_delivery_in_tx, sync_delivery_head,
    validate_attachments_array,
};
use crate::matter::MatterStoreError;
use crate::matter::v10::{
    Error, ForegroundSubmission, FrozenRuntime, InputAdmission, Result, deterministic_message_id,
    version,
};
use crate::matter::v11::{
    ExecutionSlotPhase, QueueDrainPolicy, WorkerSchedulerSlot, bump_slot_revision,
    read_scheduler_slot, set_slot_phase,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

mod images;
pub use images::DeliveryPayload;

const TIMELINE_JSON_LIMIT: usize = 64 * 1024 * 1024;

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn new_attempt_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn expect_one(count: usize) -> Result<()> {
    if count == 1 {
        Ok(())
    } else {
        Err(Error::Conflict)
    }
}

fn encode_timeline_body(payload: &Value) -> Result<String> {
    let body = serde_json::to_string(payload)?;
    peer_protocol::decode_unique_json(
        body.as_bytes(),
        peer_protocol::JsonLimits {
            bytes: TIMELINE_JSON_LIMIT,
            nodes: 65_536,
            depth: 64,
            string_bytes: TIMELINE_JSON_LIMIT,
        },
    )
    .map_err(|_| Error::Invalid)?;
    Ok(body)
}

fn enqueue_timeline_pending(
    db: &Connection,
    (workspace, now): (&str, i64),
    logical: &str,
    kind: &str,
    entity: &str,
    purpose: &str,
    payload: &Value,
) -> Result<String> {
    let body = encode_timeline_body(payload)?;
    let (bot, seq): (String, i64) = db.query_row(
        "UPDATE logical_conversations SET next_seq=next_seq+1,revision=revision+1
         WHERE logical_conversation_id=?1 AND workspace_id=?2 AND next_seq<9007199254740991
         RETURNING bot_id,next_seq-1",
        params![logical, workspace],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let message = deterministic_message_id(workspace, &bot, logical, kind, entity, purpose);
    db.execute(
        "INSERT INTO timeline_outbox(
            deterministic_message_id,entity_kind,entity_id,purpose,
            target_logical_conversation_id,seq,payload_json,payload_digest,state,next_due_at
         ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,'pending',?9)",
        params![
            message,
            kind,
            entity,
            purpose,
            logical,
            seq,
            body,
            sha256_hex(body.as_bytes()),
            now
        ],
    )?;
    Ok(message)
}

fn foreground_idempotency_key(
    canonical_logical: &str,
    input: &str,
    text: &str,
    question: Option<&str>,
) -> Result<String> {
    // Preserve the exact v10 `idempotency_key` formula unchanged.
    Ok(sha256_hex(&serde_json::to_vec(&(
        "foreground",
        canonical_logical,
        input,
        text,
        question,
    ))?))
}

struct VerifiedOrdinaryRecord {
    attempt_id: String,
    input_ref: String,
    idempotency_key: String,
    state: String,
    generation: i64,
    text: String,
    question_id: Option<String>,
    matter_bound: bool,
    message: Option<Value>,
    admission: Option<InputAdmission>,
}

fn load_verified_ordinary_in_tx(
    tx: &Connection,
    logical: &str,
    input: &str,
) -> Result<Option<VerifiedOrdinaryRecord>> {
    let found = tx
        .query_row(
            "SELECT attempt_id, input_ref, idempotency_key, fingerprint, state
             FROM turn_attempts
             WHERE logical_conversation_id = ?1
               AND input_id = ?2
               AND parent_attempt_id IS NULL",
            params![logical, input],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            },
        )
        .optional()?;
    let Some((attempt_id, input_ref, idempotency_key, fingerprint, state)) = found else {
        return Ok(None);
    };

    // D05: `input_admissions` row must exist and match `attempt_id` & `input_ref`.
    let adm_row = tx
        .query_row(
            "SELECT original_attempt_id, input_ref, generation, binding_json
             FROM input_admissions
             WHERE logical_conversation_id = ?1 AND input_id = ?2",
            params![logical, input],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            },
        )
        .optional()?
        .ok_or(Error::Corrupt)?;
    if adm_row.0 != attempt_id || adm_row.1 != input_ref {
        return Err(Error::Corrupt);
    }
    let admission = adm_row
        .3
        .as_deref()
        .map(|raw| serde_json::from_str::<InputAdmission>(raw).map_err(|_| Error::Corrupt))
        .transpose()?;

    // D05: `timeline_outbox` row must exist and pass SHA-256 digest verification.
    let outbox_row = tx
        .query_row(
            "SELECT payload_json, payload_digest, entity_kind, purpose
             FROM timeline_outbox
             WHERE deterministic_message_id = ?1
               AND target_logical_conversation_id = ?2",
            params![input_ref, logical],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            },
        )
        .optional()?
        .ok_or(Error::Corrupt)?;
    if outbox_row.2 != "input"
        || outbox_row.3 != "input"
        || sha256_hex(outbox_row.0.as_bytes()) != outbox_row.1
    {
        return Err(Error::Corrupt);
    }
    let body: Value = serde_json::from_str(&outbox_row.0).map_err(|_| Error::Corrupt)?;
    if body["input"].as_str() != Some(input) {
        return Err(Error::Corrupt);
    }
    let text = body["text"].as_str().ok_or(Error::Corrupt)?.to_owned();
    if sha256_hex(text.as_bytes()) != fingerprint {
        return Err(Error::Corrupt);
    }
    let question_id = match body.get("questionId") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return Err(Error::Corrupt),
    };
    let matter_bound = body.get("matterId").is_some_and(|v| !v.is_null());
    let message = match body.get("message") {
        None => None,
        Some(v @ Value::Object(_)) => Some(v.clone()),
        Some(_) => return Err(Error::Corrupt),
    };

    Ok(Some(VerifiedOrdinaryRecord {
        attempt_id,
        input_ref,
        idempotency_key,
        state,
        generation: adm_row.2,
        text,
        question_id,
        matter_bound,
        message,
        admission,
    }))
}

/// The lookup never repairs an admission or infers a negative from a missing row.
pub(in crate::matter) fn desktop_admission_in_tx(
    db: &Connection,
    bot: &str,
    logical: &str,
    input: &str,
) -> Result<Option<String>> {
    let Some(record) = load_verified_ordinary_in_tx(db, logical, input)? else {
        return Ok(None);
    };
    if record.matter_bound
        || record.question_id.is_some()
        || record.message.as_ref().and_then(|m| m["surface"].as_str()) != Some("desktop")
        || record.admission.as_ref().is_none_or(|a| a.bot != bot || a.generation != record.generation)
        || record.idempotency_key != foreground_idempotency_key(logical, input, &record.text, None)?
    {
        return Ok(None);
    }
    Ok(Some(record.attempt_id))
}

fn admissions_semantically_equal(
    stored: Option<&InputAdmission>,
    requested: Option<&InputAdmission>,
) -> bool {
    match (stored, requested) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.bot == b.bot
                && a.generation == b.generation
                && a.binding == b.binding
                && a.provider_digest == b.provider_digest
                && a.policy_revision == b.policy_revision
                && a.memory_epoch == b.memory_epoch
                && a.memory_admission == b.memory_admission
                && a.locked.kind == b.locked.kind
                && a.locked.instance_id == b.locked.instance_id
                && a.locked.manifest_id == b.locked.manifest_id
                && a.locked.account_scope_fingerprint == b.locked.account_scope_fingerprint
                && a.locked.handoff_origin == b.locked.handoff_origin
        }
        _ => false,
    }
}

fn ordinary_messages_equal(stored: Option<&Value>, requested: Option<&Value>) -> bool {
    match (stored, requested) {
        (None, None) => true,
        (Some(Value::Object(a)), Some(Value::Object(b))) => {
            if a.len() != b.len() {
                return false;
            }
            for (k, av) in a {
                let Some(bv) = b.get(k) else {
                    return false;
                };
                if k == "createdAt" && av.is_string() && bv.is_string() {
                    continue;
                }
                if av != bv {
                    return false;
                }
            }
            true
        }
        _ => false,
    }
}

fn verify_ordinary_equivalence(
    ord: &VerifiedOrdinaryRecord,
    canonical_logical: &str,
    submission: &ForegroundSubmission<'_>,
    message: Option<&Value>,
) -> Result<()> {
    let expected_key = foreground_idempotency_key(
        canonical_logical,
        submission.input,
        submission.text,
        submission.question,
    )?;
    if ord.idempotency_key != expected_key
        || ord.text != submission.text
        || ord.question_id.as_deref() != submission.question
        || ord.generation != submission.generation
        || !admissions_semantically_equal(ord.admission.as_ref(), submission.admission)
        || !ordinary_messages_equal(ord.message.as_ref(), message)
    {
        return Err(Error::OperationConflict);
    }
    Ok(())
}

fn read_foreground_head_runtime(
    tx: &Connection,
    workspace: &str,
    bot: &str,
    logical: &str,
) -> Result<Option<FrozenRuntime>> {
    let (generation, raw, first): (i64, Option<String>, Option<String>) = tx.query_row(
        "SELECT coalesce(b.generation,0), b.runtime_json,
          (SELECT i.binding_json FROM input_admissions i
           JOIN timeline_outbox t ON t.deterministic_message_id=i.input_ref
           WHERE i.logical_conversation_id=l.logical_conversation_id
             AND t.target_logical_conversation_id=l.logical_conversation_id
             AND i.generation=coalesce(b.generation,0)
             AND i.binding_json IS NOT NULL
             AND json_type(t.payload_json,'$.matterId') IS NULL
           ORDER BY t.seq LIMIT 1)
         FROM logical_conversations l
         LEFT JOIN foreground_boundaries b USING(logical_conversation_id)
         WHERE l.workspace_id=?1 AND l.bot_id=?2 AND l.logical_conversation_id=?3
         ORDER BY b.generation DESC LIMIT 1",
        params![workspace, bot, logical],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    if let Some(s) = raw {
        return Ok(Some(serde_json::from_str::<FrozenRuntime>(&s)?));
    }
    if let Some(s) = first {
        let a: InputAdmission = serde_json::from_str(&s)?;
        if a.bot != bot || a.generation != generation {
            return Err(Error::Corrupt);
        }
        return Ok(Some(FrozenRuntime {
            locked: a.locked,
            binding: a.binding,
            pack: None,
        }));
    }
    Ok(None)
}

fn verify_ordinary_admission_prechecks_in_tx(
    tx: &Connection,
    workspace: &str,
    bot: &str,
    logical: &str,
    submission: &ForegroundSubmission<'_>,
) -> Result<std::result::Result<(), MainChatConflictKind>> {
    if let Some(a) = submission.admission
        && let Some(current) = read_foreground_head_runtime(tx, workspace, bot, logical)?
        && (current.binding != a.binding
            || current.locked.account_scope_fingerprint != a.locked.account_scope_fingerprint
            || current.locked.instance_id != a.locked.instance_id)
    {
        return Ok(Err(MainChatConflictKind::RuntimeBindingConflict));
    }
    if let Some(q) = submission.question {
        let already_answered: bool = tx
            .prepare(
                "SELECT 1 FROM foreground_answers
                 WHERE logical_conversation_id = ?1 AND question_id = ?2",
            )?
            .exists(params![logical, q])?;
        if already_answered {
            return Ok(Err(MainChatConflictKind::QuestionClosed));
        }
    }
    Ok(Ok(()))
}

fn insert_ordinary_foreground_in_tx(
    tx: &Connection,
    request: &ForegroundSubmission<'_>,
    canonical_logical: &str,
    message: Option<&Value>,
) -> Result<(String, String)> {
    let key = foreground_idempotency_key(
        canonical_logical,
        request.input,
        request.text,
        request.question,
    )?;
    let attempt = new_attempt_id();
    let at = crate::lease::stamp(request.now).map_err(|_| Error::Invalid)?;
    let entity = sha256_hex(&serde_json::to_vec(&(canonical_logical, request.input))?);
    let mut body = json!({
        "text": request.text,
        "input": request.input,
        "createdAt": at,
        "questionId": request.question,
    });
    if let Some(m) = message {
        body["message"] = m.clone();
    }
    let input_ref = enqueue_timeline_pending(
        tx,
        (request.workspace, request.now),
        canonical_logical,
        "input",
        &entity,
        "input",
        &body,
    )?;
    tx.execute(
        "INSERT INTO turn_attempts(attempt_id,logical_conversation_id,input_id,input_ref,idempotency_key,fingerprint,state,created_at,updated_at)
         VALUES(?1,?2,?3,?4,?5,?6,'queued',?7,?7)",
        params![
            attempt,
            canonical_logical,
            request.input,
            input_ref,
            key,
            sha256_hex(request.text.as_bytes()),
            request.now,
        ],
    )?;
    tx.execute(
        "INSERT INTO input_admissions(logical_conversation_id,input_id,original_attempt_id,input_ref,generation,binding_json)
         VALUES(?1,?2,?3,?4,?5,?6)",
        params![
            canonical_logical,
            request.input,
            attempt,
            input_ref,
            request.generation,
            request.admission.map(serde_json::to_string).transpose()?,
        ],
    )?;
    if let Some(q) = request.question {
        expect_one(tx.execute(
            "INSERT INTO foreground_answers VALUES(?1,?2,?3) ON CONFLICT(logical_conversation_id,question_id) DO NOTHING",
            params![canonical_logical, q, request.input],
        )?)?;
    }
    expect_one(tx.execute(
        "UPDATE workspace_writer SET projection_seq=projection_seq+1 WHERE workspace_id=?1 AND mode='active'",
        [request.workspace],
    )?)?;
    Ok((attempt, input_ref))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MainChatConflictKind {
    CrossScopeKeyCollision,
    UnclaimedDualRetention,
    PayloadMismatch,
    MissingEquivalenceProof,
    MatterBoundKey,
    RuntimeBindingConflict,
    QuestionClosed,
    ClaimMismatch,
    BusyDirectDisallowed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MainChatOrdinaryReceipt {
    pub attempt_id: String,
    pub input_ref: String,
    pub state: String,
    pub generation: i64,
    pub legal_delivery: Option<WorkerDeliveryRow>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MainChatAdmissionOutcome {
    AdmittedDirect {
        attempt_id: String,
        input_ref: String,
        slot_revision: i64,
    },
    ClaimedDirect {
        row: Box<WorkerDeliveryRow>,
        head: Box<WorkerDeliveryHead>,
        slot: Box<WorkerSchedulerSlot>,
    },
    HandedOffClaim {
        attempt_id: String,
        input_ref: String,
        delivery: Box<WorkerDeliveryRow>,
        slot_revision: i64,
    },
    QueuedTray {
        outcome: Box<EnqueueDeliveryOutcome>,
        slot_revision: i64,
    },
    IdleDirectEligible {
        canonical_logical: String,
        bot_id: String,
    },
    ReplayedOrdinary(Box<MainChatOrdinaryReceipt>),
    ReplayedTray {
        row: Box<WorkerDeliveryRow>,
        head: Box<WorkerDeliveryHead>,
    },
    Blocked {
        reason: String,
    },
    Conflict(MainChatConflictKind),
    RejectedBusyPayload,
}

impl MainChatAdmissionOutcome {
    /// Returns `true` only when this transaction actually persisted new state.
    /// Read-only replays, blocks, conflicts, and rejections are strictly zero-write.
    pub fn mutated(&self) -> bool {
        matches!(
            self,
            Self::AdmittedDirect { .. }
                | Self::ClaimedDirect { .. }
                | Self::HandedOffClaim { .. }
                | Self::QueuedTray { .. }
        )
    }
}

pub struct MainChatDirectOrTray<'a> {
    pub submission: ForegroundSubmission<'a>,
    pub message: Option<&'a Value>,
    pub tray: &'a EnqueueDeliveryCmd,
    pub logical_hint: Option<&'a str>,
    pub hint_active_in_memory: bool,
    pub tray_compatible: bool,
    pub occupy_slot_on_direct: Option<&'a str>,
}

pub(in crate::matter) enum MainChatDecisionMode<'a> {
    TrayIfActiveOrEnqueue {
        cmd: &'a EnqueueDeliveryCmd,
        logical_hint: Option<&'a str>,
        hint_active_in_memory: bool,
        // Across a host change we may only prove idle, never enqueue on behalf of the old host.
        require_idle: bool,
    },
    TrayOrClaimIdle {
        cmd: &'a EnqueueDeliveryCmd,
        hint_active_in_memory: bool,
    },
    DirectOrTray(MainChatDirectOrTray<'a>),
    ClaimedHandoff {
        submission: ForegroundSubmission<'a>,
        payload: DeliveryPayload<'a>,
    },
    DirectOnlyLegacy {
        submission: ForegroundSubmission<'a>,
        message: Option<&'a Value>,
    },
}

/// Unified single-transaction MainChat admission entry point for callers
/// already inside a `BEGIN IMMEDIATE` transaction (e.g. `MatterActor::write`).
pub fn admit_main_chat_in_tx(
    db: &Connection,
    req: MainChatDirectOrTray<'_>,
) -> Result<MainChatAdmissionOutcome> {
    decide_and_apply(db, MainChatDecisionMode::DirectOrTray(req))
}

pub(in crate::matter) fn check_erasure_fence(db: &Connection) -> Result<()> {
    match crate::matter::erasure::check_pending(db) {
        Ok(()) => Ok(()),
        Err(MatterStoreError::ErasurePending) => Err(Error::Fenced),
        Err(MatterStoreError::Busy) => Err(Error::Sql(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
            Some("erasure_busy".into()),
        ))),
        Err(MatterStoreError::Invalid) => Err(Error::Invalid),
        Err(_) => Err(Error::Corrupt),
    }
}

/// D01 schema version + erasure + v11 table completeness check.
/// Returns `Ok(true)` when `user_version == 11` and all v11 tables exist,
/// `Ok(false)` on pure `user_version == 10`, `Err(Error::Version(v))` for
/// unknown versions (e.g. `>= 12`), and `Err(Error::Corrupt)` when a v11 DB
/// is missing any required v11 table.
pub(in crate::matter) fn check_schema_and_v11_completeness(db: &Connection) -> Result<bool> {
    version(db)?;
    check_erasure_fence(db)?;
    let user_ver: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if user_ver == 10 {
        return Ok(false);
    }
    let count: i64 = db.query_row(
        "SELECT COUNT(*) FROM sqlite_schema
         WHERE type='table'
           AND name IN ('worker_deliveries','worker_delivery_heads','worker_scheduler_slots')",
        [],
        |r| r.get(0),
    )?;
    if count != 3 {
        return Err(Error::Corrupt);
    }
    Ok(true)
}

fn valid_nonempty_token(raw: &str) -> bool {
    !raw.trim().is_empty() && !raw.contains('\0')
}

/// D02 canonical `(bot_id, logical_conversation_id)` resolution inside `scope`.
/// Rejects unknown IDs, foreign workspace IDs, physical Matter IDs, and
/// ambiguous aliases.
pub(in crate::matter) fn resolve_canonical_main_chat(
    db: &Connection,
    scope: &str,
    requested_bot: Option<&str>,
    candidate_id: &str,
) -> Result<(String, String)> {
    if !valid_nonempty_token(scope) || !valid_nonempty_token(candidate_id) {
        return Err(Error::Invalid);
    }
    if let Some(bot) = requested_bot
        && !valid_nonempty_token(bot)
    {
        return Err(Error::Invalid);
    }

    // 1. Exact canonical match on `logical_conversations`.
    if let Some(found) = db
        .query_row(
            "SELECT bot_id, logical_conversation_id
             FROM logical_conversations
             WHERE workspace_id = ?1
               AND logical_conversation_id = ?2
               AND (?3 IS NULL OR bot_id = ?3)",
            params![scope, candidate_id, requested_bot],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?
    {
        return Ok(found);
    }

    // 2. Reject physical Matter IDs and foreign workspace canonical IDs.
    let is_matter: bool = db
        .prepare("SELECT 1 FROM matters WHERE matter_id = ?1")?
        .exists([candidate_id])?;
    if is_matter {
        return Err(Error::Fenced);
    }
    let is_foreign_logical: bool = db
        .prepare(
            "SELECT 1 FROM logical_conversations
             WHERE logical_conversation_id = ?1 AND workspace_id != ?2",
        )?
        .exists(params![candidate_id, scope])?;
    if is_foreign_logical {
        return Err(Error::Fenced);
    }

    // 3. Authoritative legacy alias lookup within `(scope, [requested_bot])`.
    let mut stmt = db.prepare(
        "SELECT DISTINCT lc.bot_id, lc.logical_conversation_id
         FROM logical_conversations lc
         WHERE lc.workspace_id = ?1
           AND (?3 IS NULL OR lc.bot_id = ?3)
           AND (
               EXISTS(
                   SELECT 1 FROM conversation_segments cs
                   WHERE cs.logical_conversation_id = lc.logical_conversation_id
                     AND cs.legacy_conversation_id = ?2
               )
               OR EXISTS(
                   SELECT 1 FROM legacy_map lm
                   WHERE lm.workspace_id = ?1
                     AND lm.kind = 'conversation'
                     AND lm.old_key = ?2
                     AND lm.new_id = lc.logical_conversation_id
                     AND lm.disposition IN ('mapped', 'alias')
               )
           )
         LIMIT 2",
    )?;
    let mut rows = stmt.query(params![scope, candidate_id, requested_bot])?;
    let Some(first) = rows.next()? else {
        return Err(Error::Fenced);
    };
    let resolved = (first.get::<_, String>(0)?, first.get::<_, String>(1)?);
    if rows.next()?.is_some() {
        // Ambiguous alias -> fail closed.
        return Err(Error::Fenced);
    }
    Ok(resolved)
}

/// D04 check: returns `true` when any `worker_deliveries` row for this
/// MainChat target coexists with a root `turn_attempts` row WITHOUT satisfying
/// legal claim handoff (`delivery_status = 'delivered' AND version >= 2 AND
/// claim_owner IS NULL`).
pub(in crate::matter) fn has_unclaimed_dual_retention(
    db: &Connection,
    scope: &str,
    canonical_logical: &str,
) -> Result<bool> {
    if !check_schema_and_v11_completeness(db)? {
        return Ok(false);
    }
    let exists: bool = db
        .prepare(
            "SELECT 1
             FROM worker_deliveries d
             JOIN turn_attempts a
               ON a.logical_conversation_id = d.target_id
              AND a.input_id = d.delivery_id
              AND a.parent_attempt_id IS NULL
             WHERE d.scope = ?1
               AND d.target_kind = 'main_chat'
               AND d.target_id = ?2
               AND NOT (
                   d.delivery_status = 'delivered'
                   AND d.version >= 2
                   AND d.claim_owner IS NULL
               )",
        )?
        .exists(params![scope, canonical_logical])?;
    Ok(exists)
}

fn is_legal_handed_off_delivery(row: &WorkerDeliveryRow) -> bool {
    row.delivery_status == DeliveryStatus::Delivered
        && row.version >= 2
        && row.claim_owner.is_none()
}

fn has_effect_unknown_foreground(db: &Connection, canonical_logical: &str) -> Result<bool> {
    Ok(db
        .prepare(
            "SELECT 1 FROM turn_attempts
             WHERE logical_conversation_id = ?1
               AND attempt_kind = 'foreground'
               AND superseded_by_attempt_id IS NULL
               AND state = 'effect_unknown'",
        )?
        .exists([canonical_logical])?)
}

fn has_live_foreground_attempt(
    db: &Connection,
    canonical_logical: &str,
    include_queued: bool,
) -> Result<bool> {
    let sql = if include_queued {
        "SELECT 1 FROM turn_attempts
         WHERE logical_conversation_id = ?1
           AND attempt_kind = 'foreground'
           AND superseded_by_attempt_id IS NULL
           AND state IN ('queued', 'preparing', 'running', 'parked', 'suspended')"
    } else {
        "SELECT 1 FROM turn_attempts
         WHERE logical_conversation_id = ?1
           AND attempt_kind = 'foreground'
           AND superseded_by_attempt_id IS NULL
           AND state IN ('preparing', 'running', 'parked', 'suspended')"
    };
    Ok(db.prepare(sql)?.exists([canonical_logical])?)
}

fn count_pending_tray_for_target(
    db: &Connection,
    scope: &str,
    canonical_logical: &str,
) -> Result<usize> {
    let n: i64 = db.query_row(
        "SELECT COUNT(*) FROM worker_deliveries
         WHERE scope = ?1
           AND target_kind = 'main_chat'
           AND target_id = ?2
           AND delivery_status IN ('queued', 'claimed')",
        params![scope, canonical_logical],
        |r| r.get(0),
    )?;
    Ok(n.max(0) as usize)
}

fn check_active_workspace_writer(db: &Connection, scope: &str) -> Result<()> {
    let active: bool = db
        .prepare("SELECT 1 FROM workspace_writer WHERE workspace_id = ?1 AND mode = 'active'")?
        .exists([scope])?;
    if !active {
        return Err(Error::Fenced);
    }
    Ok(())
}

fn current_foreground_generation(db: &Connection, canonical_logical: &str) -> Result<i64> {
    Ok(db.query_row(
        "SELECT COALESCE((SELECT MAX(generation) FROM foreground_boundaries WHERE logical_conversation_id = ?1), 0)",
        [canonical_logical],
        |r| r.get(0),
    )?)
}

pub(super) fn verify_delivery_row_integrity(row: &WorkerDeliveryRow) -> Result<Vec<Value>> {
    if row.body_sha256 != body_sha256_hex(&row.body_text) {
        return Err(Error::Corrupt);
    }
    validate_attachments_array(&row.attachments_json).map_err(|_| Error::Corrupt)
}

pub(super) fn tray_cmd_matches_delivery(
    cmd: &EnqueueDeliveryCmd,
    cmd_attachments: &[Value],
    row: &WorkerDeliveryRow,
    row_attachments: &[Value],
    canonical_logical: &str,
) -> bool {
    row.scope == cmd.scope
        && row.target_kind == cmd.target_kind
        && row.target_id == canonical_logical
        && row.body_text == cmd.body_text
        && row.body_sha256 == body_sha256_hex(&cmd.body_text)
        && row_attachments == cmd_attachments
        && row.sender_kind == cmd.sender_kind
        && row.sender_ref == cmd.sender_ref
        && row.intent == cmd.intent
        && row.interrupt_requested == cmd.interrupt_requested
        && row.ack_unknown_risk == cmd.ack_unknown_risk
}

/// Checks whether a tray command (`EnqueueDeliveryCmd`) can be proved
/// equivalent to an already-committed ordinary `turn_attempts` + `timeline_outbox`
/// record without dropping any inline text attachments, references, or fields.
fn verify_tray_cmd_matches_ordinary(
    cmd: &EnqueueDeliveryCmd,
    cmd_attachments: &[Value],
    ord: &VerifiedOrdinaryRecord,
) -> std::result::Result<(), MainChatConflictKind> {
    if ord.text != cmd.body_text {
        return Err(MainChatConflictKind::PayloadMismatch);
    }
    if ord.question_id.is_some() {
        return Err(MainChatConflictKind::MissingEquivalenceProof);
    }
    if let Some(msg) = &ord.message {
        for unrepresented in [
            "answerTo",
            "anchorRefs",
            "quoteRefs",
            "taskRefs",
            "attachmentRefs",
            "historyRef",
            "historySnapshotId",
            "historyConfirmed",
        ] {
            if let Some(val) = msg.get(unrepresented) {
                let empty_array = val.as_array().is_some_and(Vec::is_empty);
                if !val.is_null() && !empty_array {
                    return Err(MainChatConflictKind::MissingEquivalenceProof);
                }
            }
        }
        if let Some(surface) = msg.get("surface").and_then(Value::as_str)
            && cmd.sender_kind == DeliverySenderKind::User
            && let Some(req_surface) = cmd.sender_ref.strip_prefix("owner:")
            && req_surface != surface
        {
            return Err(MainChatConflictKind::PayloadMismatch);
        }
        let stored_atts = match msg.get("attachments") {
            None => Vec::new(),
            Some(Value::Null) => return Err(MainChatConflictKind::MissingEquivalenceProof),
            Some(Value::Array(arr)) => arr.clone(),
            Some(_) => return Err(MainChatConflictKind::MissingEquivalenceProof),
        };
        if stored_atts.len() != cmd_attachments.len() {
            return Err(MainChatConflictKind::PayloadMismatch);
        }
        for (stored, incoming) in stored_atts.iter().zip(cmd_attachments.iter()) {
            if !tray_attachment_matches_ordinary(stored, incoming) {
                return Err(MainChatConflictKind::MissingEquivalenceProof);
            }
        }
    } else if !cmd_attachments.is_empty() {
        return Err(MainChatConflictKind::PayloadMismatch);
    }
    Ok(())
}

fn tray_attachment_matches_ordinary(stored: &Value, incoming: &Value) -> bool {
    if stored == incoming {
        return true;
    }
    let (Some(s_obj), Some(i_obj)) = (stored.as_object(), incoming.as_object()) else {
        return false;
    };
    // Any stored inline text or content-addressed digest not present identically
    // in the tray metadata cannot be proved equivalent from truncated metadata.
    for sensitive in ["text", "blobDigest", "draftBlobDigest", "sha256"] {
        if s_obj.get(sensitive) != i_obj.get(sensitive) {
            return false;
        }
    }
    // Check core metadata fields in order; reject missing vs null discrepancies.
    for key in ["id", "name", "kind", "mimeType", "dataUrl"] {
        if s_obj.get(key) != i_obj.get(key) {
            return false;
        }
    }
    let s_path = s_obj.get("path").or_else(|| s_obj.get("localPath"));
    let i_path = i_obj.get("path").or_else(|| i_obj.get("localPath"));
    if s_path != i_path {
        return false;
    }
    let s_size = s_obj.get("sizeBytes").or_else(|| s_obj.get("size"));
    let i_size = i_obj.get("sizeBytes").or_else(|| i_obj.get("size"));
    if s_size != i_size {
        return false;
    }
    // Any remaining unknown/nested keys must also match identically.
    for (k, v) in s_obj {
        if matches!(
            k.as_str(),
            "id" | "name"
                | "kind"
                | "mimeType"
                | "dataUrl"
                | "path"
                | "localPath"
                | "size"
                | "sizeBytes"
        ) {
            continue;
        }
        if i_obj.get(k) != Some(v) {
            return false;
        }
    }
    for (k, v) in i_obj {
        if matches!(
            k.as_str(),
            "id" | "name"
                | "kind"
                | "mimeType"
                | "dataUrl"
                | "path"
                | "localPath"
                | "size"
                | "sizeBytes"
        ) {
            continue;
        }
        if s_obj.get(k) != Some(v) {
            return false;
        }
    }
    true
}

// Only D09 for a proven scoped desktop original. User-upload normalization
// spells sizeBytes as size and adds sourceKind. All ordered bytes and
// identities must be present on both sides. Never infer from a path or hash.
fn normalized_inline_image(message: &Value, tray: &Value) -> bool {
    let (Some(m), Some(t)) = (message.as_object(), tray.as_object()) else {
        return false;
    };
    m.len() == 7
        && t.len() == 6
        && message["sourceKind"] == "user_upload"
        && tray["kind"] == "image"
        && tray["sizeBytes"].as_u64().is_some_and(|n| n > 0)
        && message["size"] == tray["sizeBytes"]
        && ["id", "name", "kind", "mimeType", "dataUrl"].iter().all(|&key| {
            tray[key].as_str().is_some_and(|v| !v.is_empty()) && tray[key] == message[key]
        })
        && tray["mimeType"].as_str().is_some_and(|mime| {
            mime.starts_with("image/")
                && tray["dataUrl"].as_str().is_some_and(|url| {
                    url.strip_prefix(&format!("data:{mime};base64,")).is_some_and(|b| !b.is_empty())
                })
        })
}

#[test]
fn normalized_inline_image_preserves_every_field() {
    let tray = serde_json::json!({
        "id":"a", "name":"same.png", "kind":"image", "mimeType":"image/png",
        "sizeBytes":3, "dataUrl":"data:image/png;base64,AQID"
    });
    let mut message = tray.clone();
    message["size"] = message.as_object_mut().unwrap().remove("sizeBytes").unwrap();
    message["sourceKind"] = "user_upload".into();
    assert!(!tray_attachment_matches_ordinary(&message, &tray));
    assert!(normalized_inline_image(&message, &tray));
    for (key, value) in [
        ("id", "b"), ("name", "other.png"), ("mimeType", "image/jpeg"),
        ("kind", "file"), ("dataUrl", "data:image/png;base64,AQIE"),
        ("sourceKind", "project"), ("path", "/same.png"), ("blobDigest", "hash"),
    ] {
        let mut other = message.clone();
        other[key] = value.into();
        assert!(!normalized_inline_image(&other, &tray), "{key}");
    }
    let mut missing = tray.clone();
    missing.as_object_mut().unwrap().remove("id");
    assert!(!normalized_inline_image(&message, &missing));
    message["size"] = 4.into();
    assert!(!normalized_inline_image(&message, &tray));
}

fn validate_tray_cmd_inputs(
    cmd: &EnqueueDeliveryCmd,
    require_nonempty_content: bool,
) -> Result<Vec<Value>> {
    if !valid_nonempty_token(&cmd.delivery_id)
        || !valid_nonempty_token(&cmd.scope)
        || !valid_nonempty_token(&cmd.target_id)
        || !valid_nonempty_token(&cmd.sender_ref)
        || cmd.body_text.len() > MAX_DELIVERY_BODY_BYTES
    {
        return Err(Error::Invalid);
    }
    let attachments = validate_attachments_array(&cmd.attachments_json)?;
    if require_nonempty_content && cmd.body_text.trim().is_empty() && attachments.is_empty() {
        return Err(Error::Invalid);
    }
    Ok(attachments)
}

fn validate_ordinary_inputs(
    submission: &ForegroundSubmission<'_>,
    message: Option<&Value>,
) -> Result<()> {
    if !valid_nonempty_token(submission.workspace)
        || !valid_nonempty_token(submission.bot)
        || !valid_nonempty_token(submission.logical)
        || !valid_nonempty_token(submission.input)
        || (submission.text.trim().is_empty()
            && message.is_none_or(|m| m["attachments"].as_array().is_none_or(Vec::is_empty)))
        || message.is_some_and(|m| {
            m["kind"] != "user_input"
                || m["role"] != "user"
                || m["inputId"] != submission.input
                || m["content"] != submission.text
                || m.get("lockedRuntime").is_some()
                || m.get("runtimeOverride").is_some()
        })
        || submission.text.len() > MAX_DELIVERY_BODY_BYTES
        || submission
            .question
            .is_some_and(|q| !valid_nonempty_token(q))
        || submission
            .admission
            .is_some_and(|a| a.bot != submission.bot || a.generation != submission.generation)
    {
        return Err(Error::Invalid);
    }
    Ok(())
}

/// Inserts a fresh queued tray row while preserving an `Idle` + paused head
/// without flipping `head.state` to `Stopping`/`Running` and back.
fn enqueue_while_paused_idle_in_tx(
    db: &Connection,
    cmd: &EnqueueDeliveryCmd,
    digest: &str,
) -> Result<EnqueueDeliveryOutcome> {
    let head =
        match get_delivery_head(db, &cmd.scope, DeliveryTargetKind::MainChat, &cmd.target_id)? {
            Some(h) => h,
            None => sync_delivery_head(
                db,
                &SyncHeadCmd {
                    scope: cmd.scope.clone(),
                    target_kind: DeliveryTargetKind::MainChat,
                    target_id: cmd.target_id.clone(),
                    matter_id: None,
                    run_id: None,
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
    let seq = head.next_seq;
    let priority = if cmd.intent == DeliveryIntent::Steer {
        100
    } else {
        0
    };
    db.execute(
        "UPDATE worker_delivery_heads
         SET next_seq = next_seq + 1, version = version + 1, updated_at = ?4
         WHERE scope = ?1 AND target_kind = ?2 AND target_id = ?3",
        params![
            cmd.scope,
            DeliveryTargetKind::MainChat.as_str(),
            cmd.target_id,
            cmd.now_ms
        ],
    )?;
    db.execute(
        "INSERT INTO worker_deliveries(
            delivery_id, scope, target_kind, target_id, matter_id, run_id, seq,
            priority_rank, sender_kind, sender_ref, intent, body_text, body_sha256,
            attachments_json, delivery_status, delivery_mode, target_epoch,
            linked_event_id, ack_unknown_risk, interrupt_requested,
            version, created_at, updated_at
         ) VALUES(?1,?2,'main_chat',?3,NULL,?4,?5,?6,?7,?8,?9,?10,?11,?12,'queued','queued_for_next_turn',?13,NULL,?14,?15,1,?16,?16)",
        params![
            cmd.delivery_id,
            cmd.scope,
            cmd.target_id,
            head.run_id,
            seq,
            priority,
            cmd.sender_kind.as_str(),
            cmd.sender_ref,
            cmd.intent.as_str(),
            cmd.body_text,
            digest,
            cmd.attachments_json,
            head.current_epoch,
            i64::from(cmd.ack_unknown_risk),
            i64::from(cmd.interrupt_requested),
            cmd.now_ms,
        ],
    )?;
    let updated_head =
        get_delivery_head(db, &cmd.scope, DeliveryTargetKind::MainChat, &cmd.target_id)?
            .ok_or(Error::Corrupt)?;
    let row = get_delivery_by_id(db, &cmd.delivery_id)?.ok_or(Error::Corrupt)?;
    Ok(EnqueueDeliveryOutcome::QueuedForNextTurn {
        row,
        head: updated_head,
        reason: "queue_paused".to_owned(),
    })
}

/// Core D01–D14 single-transaction decision and execution engine.
pub(in crate::matter) fn decide_and_apply(
    db: &Connection,
    mode: MainChatDecisionMode<'_>,
) -> Result<MainChatAdmissionOutcome> {
    // -------------------------------------------------------------------------
    // D01: Common pre-checks (version, erasure fence, v11 completeness, inputs)
    // -------------------------------------------------------------------------
    let has_v11 = check_schema_and_v11_completeness(db)?;

    let (
        scope,
        requested_bot,
        raw_target,
        logical_hint,
        key,
        tray_cmd_opt,
        tray_attachments,
        submission_opt,
        message_opt,
        claim_opt,
        hint_active,
        tray_compatible,
        occupy_slot_on_direct,
        is_tray_if_active,
        is_tray_or_claim_idle,
        is_legacy_direct_only,
    ) = match &mode {
        MainChatDecisionMode::TrayIfActiveOrEnqueue {
            cmd,
            logical_hint,
            hint_active_in_memory,
            ..
        } => {
            if cmd.target_kind != DeliveryTargetKind::MainChat {
                return Err(Error::Invalid);
            }
            let atts = validate_tray_cmd_inputs(cmd, true)?;
            (
                cmd.scope.as_str(),
                None,
                cmd.target_id.as_str(),
                *logical_hint,
                cmd.delivery_id.as_str(),
                Some(*cmd),
                atts,
                None,
                None,
                None,
                *hint_active_in_memory,
                true,
                None,
                true,
                false,
                false,
            )
        }
        MainChatDecisionMode::TrayOrClaimIdle {
            cmd,
            hint_active_in_memory,
        } => {
            let _owner = cmd
                .claim_owner
                .strip_prefix("main_chat:")
                .filter(|s| valid_nonempty_token(s))
                .ok_or(Error::Invalid)?;
            if cmd.target_kind != DeliveryTargetKind::MainChat || cmd.ack_unknown_risk {
                return Err(Error::Fenced);
            }
            let atts = validate_tray_cmd_inputs(cmd, true)?;
            (
                cmd.scope.as_str(),
                None,
                cmd.target_id.as_str(),
                None,
                cmd.delivery_id.as_str(),
                Some(*cmd),
                atts,
                None,
                None,
                None,
                *hint_active_in_memory,
                true,
                None,
                false,
                true,
                false,
            )
        }
        MainChatDecisionMode::DirectOrTray(req) => {
            if req.tray.target_kind != DeliveryTargetKind::MainChat {
                return Err(Error::Invalid);
            }
            validate_ordinary_inputs(&req.submission, req.message)?;
            let atts = validate_tray_cmd_inputs(req.tray, req.tray_compatible)?;
            if req.tray.scope != req.submission.workspace
                || req.tray.delivery_id != req.submission.input
                || req.tray.body_text != req.submission.text
            {
                return Err(Error::Invalid);
            }
            (
                req.submission.workspace,
                Some(req.submission.bot),
                req.tray.target_id.as_str(),
                req.logical_hint.or(Some(req.submission.logical)),
                req.submission.input,
                Some(req.tray),
                atts,
                Some(&req.submission),
                req.message,
                None,
                req.hint_active_in_memory,
                req.tray_compatible,
                req.occupy_slot_on_direct,
                false,
                false,
                false,
            )
        }
        MainChatDecisionMode::ClaimedHandoff {
            submission,
            payload,
        } => {
            let claim = payload.claim().ok_or(Error::Invalid)?;
            validate_ordinary_inputs(submission, payload.message())?;
            (
                submission.workspace,
                Some(submission.bot),
                submission.logical,
                None,
                submission.input,
                None,
                Vec::new(),
                Some(submission),
                payload.message(),
                Some((claim, payload)),
                false,
                false,
                None,
                false,
                false,
                false,
            )
        }
        MainChatDecisionMode::DirectOnlyLegacy {
            submission,
            message,
        } => {
            validate_ordinary_inputs(submission, *message)?;
            (
                submission.workspace,
                Some(submission.bot),
                submission.logical,
                None,
                submission.input,
                None,
                Vec::new(),
                Some(submission),
                *message,
                None,
                false,
                false,
                None,
                false,
                false,
                true,
            )
        }
    };

    // -------------------------------------------------------------------------
    // D02: Common access eligibility & canonical `(bot_id, L)` resolution
    // -------------------------------------------------------------------------
    check_active_workspace_writer(db, scope)?;
    let (bot_id, canonical_logical) =
        resolve_canonical_main_chat(db, scope, requested_bot, raw_target)?;
    if let Some(hint) = logical_hint {
        let (hint_bot, hint_logical) = resolve_canonical_main_chat(db, scope, requested_bot, hint)?;
        if hint_bot != bot_id || hint_logical != canonical_logical {
            return Err(Error::Fenced);
        }
    }

    // Pure v10 database (no v11 tray tables): reject tray-only claims, allow
    // D05/D06/D10/D11/D13 ordinary admission and return IdleDirectEligible for
    // TrayIfActiveOrEnqueue.
    if !has_v11 {
        if is_tray_or_claim_idle || claim_opt.is_some() {
            return Err(Error::Version(10));
        }
        let existing_ordinary = load_verified_ordinary_in_tx(db, &canonical_logical, key)?;
        if let Some(ord) = existing_ordinary {
            if ord.matter_bound {
                return Ok(MainChatAdmissionOutcome::Conflict(
                    MainChatConflictKind::MatterBoundKey,
                ));
            }
            if let Some(sub) = submission_opt {
                if verify_ordinary_equivalence(&ord, &canonical_logical, sub, message_opt).is_err()
                {
                    return Ok(MainChatAdmissionOutcome::Conflict(
                        MainChatConflictKind::PayloadMismatch,
                    ));
                }
            } else if let Some(cmd) = tray_cmd_opt
                && let Err(kind) = verify_tray_cmd_matches_ordinary(cmd, &tray_attachments, &ord)
            {
                return Ok(MainChatAdmissionOutcome::Conflict(kind));
            }
            return Ok(MainChatAdmissionOutcome::ReplayedOrdinary(Box::new(
                MainChatOrdinaryReceipt {
                    attempt_id: ord.attempt_id,
                    input_ref: ord.input_ref,
                    state: ord.state,
                    generation: ord.generation,
                    legal_delivery: None,
                },
            )));
        }
        if has_effect_unknown_foreground(db, &canonical_logical)? {
            return Ok(MainChatAdmissionOutcome::Blocked {
                reason: "effect_unknown".into(),
            });
        }
        if is_tray_if_active {
            return Ok(MainChatAdmissionOutcome::IdleDirectEligible {
                canonical_logical,
                bot_id,
            });
        }
        let sub = submission_opt.ok_or(Error::Invalid)?;
        if current_foreground_generation(db, &canonical_logical)? != sub.generation {
            return Err(Error::Fenced);
        }
        if let Err(kind) =
            verify_ordinary_admission_prechecks_in_tx(db, scope, &bot_id, &canonical_logical, sub)?
        {
            return Ok(MainChatAdmissionOutcome::Conflict(kind));
        }
        let (attempt_id, input_ref) =
            insert_ordinary_foreground_in_tx(db, sub, &canonical_logical, message_opt)?;
        return Ok(MainChatAdmissionOutcome::AdmittedDirect {
            attempt_id,
            input_ref,
            slot_revision: 0,
        });
    }

    // -------------------------------------------------------------------------
    // D03: Cross-workspace / cross-target same-key check + D05 tray integrity
    // -------------------------------------------------------------------------
    let existing_delivery = get_delivery_by_id(db, key)?;
    let existing_delivery_atts = if let Some(ref d) = existing_delivery {
        let atts = verify_delivery_row_integrity(d)?;
        if d.scope != scope
            || d.target_kind != DeliveryTargetKind::MainChat
            || d.target_id != canonical_logical
        {
            return Ok(MainChatAdmissionOutcome::Conflict(
                MainChatConflictKind::CrossScopeKeyCollision,
            ));
        }
        Some(atts)
    } else {
        None
    };

    // -------------------------------------------------------------------------
    // D04: Unclaimed / illegal dual-retention detection (same-key & target-wide)
    // -------------------------------------------------------------------------
    if has_unclaimed_dual_retention(db, scope, &canonical_logical)? {
        return Ok(MainChatAdmissionOutcome::Conflict(
            MainChatConflictKind::UnclaimedDualRetention,
        ));
    }

    // -------------------------------------------------------------------------
    // D05: Load and verify ordinary record (`turn_attempts` + `input_admissions`
    // + `timeline_outbox` digest)
    // -------------------------------------------------------------------------
    let existing_ordinary = load_verified_ordinary_in_tx(db, &canonical_logical, key)?;
    if let Some(ref ord) = existing_ordinary
        && ord.matter_bound
    {
        return Ok(MainChatAdmissionOutcome::Conflict(
            MainChatConflictKind::MatterBoundKey,
        ));
    }

    // -------------------------------------------------------------------------
    // D09: Legal `claim` conditional handoff (`claim = Some(row)`)
    // -------------------------------------------------------------------------
    if let Some((claim, payload)) = claim_opt {
        let sub = submission_opt.ok_or(Error::Invalid)?;
        // Never allow a claim to overwrite an existing ordinary attempt or stale delivered row.
        if existing_ordinary.is_some() {
            return Ok(MainChatAdmissionOutcome::Conflict(
                MainChatConflictKind::ClaimMismatch,
            ));
        }
        // D09 mandatory generation check (must match current active generation).
        if current_foreground_generation(db, &canonical_logical)? != sub.generation {
            return Err(Error::Fenced);
        }
        if let Err(kind) =
            verify_ordinary_admission_prechecks_in_tx(db, scope, &bot_id, &canonical_logical, sub)?
        {
            return Ok(MainChatAdmissionOutcome::Conflict(kind));
        }
        let slot =
            read_scheduler_slot(db, scope, DeliveryTargetKind::MainChat, &canonical_logical)?;
        let expected_owner = slot.owner_epoch.as_ref().map(|e| format!("main_chat:{e}"));
        let stored = existing_delivery_atts.as_deref().unwrap_or_default();
        let attachments_match = if payload.verified_original() {
            crate::matter::v10::actor::send_record::original_desktop_row(
                db, &bot_id, claim, slot.state_revision,
            )?
        } else if stored.iter().any(|part| part.get("mainChatInputV1").is_some())
            || message_opt.is_some_and(|m| m.get("quoteRefs").is_some_and(|q| !q.as_array().is_some_and(Vec::is_empty))) {
            false
        } else { match message_opt.and_then(|message| message.get("attachments")) {
            None => stored.is_empty(),
            Some(Value::Array(items)) => {
                items.len() == stored.len()
                    && (items
                        .iter()
                        .zip(stored)
                        .all(|(item, tray)| tray_attachment_matches_ordinary(item, tray))
                        || (message_opt.is_some_and(|m| m["surface"] == "desktop")
                            && (payload.verified_spills()
                                || items
                                    .iter()
                                    .zip(stored)
                                    .all(|(item, tray)| normalized_inline_image(item, tray)))
                            && crate::matter::v10::actor::send_record::original_desktop_row(
                                db,
                                &bot_id,
                                claim,
                                slot.state_revision,
                            )?))
            }
            Some(_) => false,
        }};
        let claim_valid = attachments_match
            && claim.delivery_id == sub.input
            && claim.scope == scope
            && claim.target_kind == DeliveryTargetKind::MainChat
            && claim.target_id == canonical_logical
            && claim.body_text == sub.text
            && claim.body_sha256 == body_sha256_hex(&claim.body_text)
            && !claim.ack_unknown_risk
            && claim.delivery_status == DeliveryStatus::Claimed
            && claim.claim_lease_until.is_some_and(|until| until > sub.now)
            && claim.claim_owner.is_some()
            && claim.claim_owner == expected_owner
            && existing_delivery.as_ref() == Some(claim)
            && slot.slot_phase == ExecutionSlotPhase::Preparing
            && slot.active_turn_id.is_none()
            && slot.drain_policy == QueueDrainPolicy::Auto
            && !has_unconfirmed_handoff(
                db,
                scope,
                DeliveryTargetKind::MainChat,
                &canonical_logical,
            )?
            && !has_effect_unknown_foreground(db, &canonical_logical)?
            && claim.delivery_mode != Some(super::DeliveryMode::SteeredLive)
            && get_delivery_head(db, scope, DeliveryTargetKind::MainChat, &canonical_logical)?
                .is_some_and(|head| {
                    head.current_epoch == claim.target_epoch
                        && head.active_turn_id.is_none()
                        && head.state == DeliveryHeadState::Running
                        && !head.pending_approval
                        && head.superseded_by_run_id.is_none()
                })
            && crate::matter::v11::scheduler::may_advance_tray(db, scope, &canonical_logical)?;
        if !claim_valid {
            return Ok(MainChatAdmissionOutcome::Conflict(
                MainChatConflictKind::ClaimMismatch,
            ));
        }
        let updated = db.execute(
            "UPDATE worker_deliveries
             SET delivery_status='delivered',
                 delivery_mode='queued_for_next_turn',
                 claim_owner=NULL,
                 claim_lease_until=NULL,
                 version=version+1,
                 updated_at=?1
             WHERE delivery_id=?2
               AND scope=?3
               AND target_kind='main_chat'
               AND target_id=?4
               AND version=?5
               AND delivery_status='claimed'
               AND claim_owner=?6
               AND claim_lease_until>?1
               AND ack_unknown_risk=0",
            params![
                sub.now,
                sub.input,
                scope,
                canonical_logical,
                claim.version,
                claim.claim_owner,
            ],
        )?;
        if updated != 1 {
            return Ok(MainChatAdmissionOutcome::Conflict(
                MainChatConflictKind::ClaimMismatch,
            ));
        }
        let (attempt_id, input_ref) =
            insert_ordinary_foreground_in_tx(db, sub, &canonical_logical, message_opt)?;
        let slot_revision = bump_slot_revision(
            db,
            scope,
            DeliveryTargetKind::MainChat,
            &canonical_logical,
            sub.now,
        )?;
        let delivery = get_delivery_by_id(db, sub.input)?.ok_or(Error::Corrupt)?;
        return Ok(MainChatAdmissionOutcome::HandedOffClaim {
            attempt_id,
            input_ref,
            delivery: Box::new(delivery),
            slot_revision,
        });
    }

    // -------------------------------------------------------------------------
    // D06: Already-committed ordinary key (single-table OR legal delivered>=v2)
    // Checked BEFORE current slot phase / blocker / busy state. Zero writes!
    // -------------------------------------------------------------------------
    if let Some(ord) = existing_ordinary {
        if let Some(ref d) = existing_delivery
            && !is_legal_handed_off_delivery(d)
        {
            return Ok(MainChatAdmissionOutcome::Conflict(
                MainChatConflictKind::UnclaimedDualRetention,
            ));
        }
        if let Some(sub) = submission_opt {
            if verify_ordinary_equivalence(&ord, &canonical_logical, sub, message_opt).is_err() {
                return Ok(MainChatAdmissionOutcome::Conflict(
                    MainChatConflictKind::PayloadMismatch,
                ));
            }
            if let (Some(cmd), Some(del), Some(del_atts)) = (
                tray_cmd_opt,
                existing_delivery.as_ref(),
                existing_delivery_atts.as_deref(),
            ) && !tray_cmd_matches_delivery(
                cmd,
                &tray_attachments,
                del,
                del_atts,
                &canonical_logical,
            ) {
                return Ok(MainChatAdmissionOutcome::Conflict(
                    MainChatConflictKind::PayloadMismatch,
                ));
            }
        } else if let Some(cmd) = tray_cmd_opt {
            if let (Some(del), Some(del_atts)) = (
                existing_delivery.as_ref(),
                existing_delivery_atts.as_deref(),
            ) && !tray_cmd_matches_delivery(
                cmd,
                &tray_attachments,
                del,
                del_atts,
                &canonical_logical,
            ) {
                return Ok(MainChatAdmissionOutcome::Conflict(
                    MainChatConflictKind::PayloadMismatch,
                ));
            }
            if let Err(kind) = verify_tray_cmd_matches_ordinary(cmd, &tray_attachments, &ord) {
                return Ok(MainChatAdmissionOutcome::Conflict(kind));
            }
        }
        return Ok(MainChatAdmissionOutcome::ReplayedOrdinary(Box::new(
            MainChatOrdinaryReceipt {
                attempt_id: ord.attempt_id,
                input_ref: ord.input_ref,
                state: ord.state,
                generation: ord.generation,
                legal_delivery: existing_delivery,
            },
        )));
    }

    // -------------------------------------------------------------------------
    // D07: Already-committed tray-only key (queued/claimed/steered_live/cancelled/failed)
    // Checked BEFORE current slot phase / blocker / busy state. Zero writes!
    // -------------------------------------------------------------------------
    if let Some(del) = existing_delivery {
        if is_legacy_direct_only {
            // Direct `admit_delivery(None)` MUST NOT create an ordinary attempt
            // when a tray delivery already owns this key (would cause D04 dual retention).
            return Ok(MainChatAdmissionOutcome::Conflict(
                MainChatConflictKind::PayloadMismatch,
            ));
        }
        if !tray_compatible {
            // Request carries rich fields not stored in `worker_deliveries`;
            // cannot prove full content equivalence against truncated metadata.
            return Ok(MainChatAdmissionOutcome::Conflict(
                MainChatConflictKind::MissingEquivalenceProof,
            ));
        }
        let cmd = tray_cmd_opt.ok_or(Error::Invalid)?;
        let del_atts = existing_delivery_atts.as_deref().unwrap_or(&[]);
        if !tray_cmd_matches_delivery(cmd, &tray_attachments, &del, del_atts, &canonical_logical) {
            return Ok(MainChatAdmissionOutcome::Conflict(
                MainChatConflictKind::PayloadMismatch,
            ));
        }
        let head = get_delivery_head(db, scope, DeliveryTargetKind::MainChat, &canonical_logical)?
            .ok_or(Error::Corrupt)?;
        return Ok(MainChatAdmissionOutcome::ReplayedTray {
            row: Box::new(del),
            head: Box::new(head),
        });
    }

    // -------------------------------------------------------------------------
    // An isolated scoped refusal owns its input key without owning a tray
    // row. A later direct submission must not treat that absence as fresh.
    if db.prepare("SELECT 1 FROM control_operations WHERE scope=? AND principal='owner:desktop'
        AND operation_id=? AND method='project.bot.submitInput'")?.exists(params![scope, key])?
    {
        return Ok(MainChatAdmissionOutcome::Conflict(
            MainChatConflictKind::MissingEquivalenceProof,
        ));
    }

    // D10: New request — Blocker check (`RecoveryBlocked`, unconfirmed handoff,
    // `effect_unknown` attempt or head)
    // -------------------------------------------------------------------------
    let slot = read_scheduler_slot(db, scope, DeliveryTargetKind::MainChat, &canonical_logical)?;
    let existing_head =
        get_delivery_head(db, scope, DeliveryTargetKind::MainChat, &canonical_logical)?;
    if slot.slot_phase == ExecutionSlotPhase::RecoveryBlocked
        || has_unconfirmed_handoff(db, scope, DeliveryTargetKind::MainChat, &canonical_logical)?
        || existing_head
            .as_ref()
            .is_some_and(|h| h.state == DeliveryHeadState::EffectUnknown)
        || has_effect_unknown_foreground(db, &canonical_logical)?
    {
        let reason = slot
            .pause_reason
            .unwrap_or_else(|| "effect_unknown".to_owned());
        return Ok(MainChatAdmissionOutcome::Blocked { reason });
    }

    // -------------------------------------------------------------------------
    // D11: New request — generation / runtime / question pre-checks
    // -------------------------------------------------------------------------
    if let Some(sub) = submission_opt {
        if current_foreground_generation(db, &canonical_logical)? != sub.generation {
            return Err(Error::Fenced);
        }
        if let Err(kind) =
            verify_ordinary_admission_prechecks_in_tx(db, scope, &bot_id, &canonical_logical, sub)?
        {
            return Ok(MainChatAdmissionOutcome::Conflict(kind));
        }
    }

    // -------------------------------------------------------------------------
    // D12: New request — Busy / Active attempt / Backlog / Paused / Active hint
    // -------------------------------------------------------------------------
    let pending_tray = count_pending_tray_for_target(db, scope, &canonical_logical)?;
    let reserved = crate::matter::v11::scheduler::has_parent_claim(db, scope, &canonical_logical)?;
    let live_fg_all = has_live_foreground_attempt(db, &canonical_logical, true)?;
    let live_fg_active = has_live_foreground_attempt(db, &canonical_logical, false)?;
    let must_enqueue = reserved
        || if is_legacy_direct_only {
            slot.slot_phase.is_busy()
                || slot.drain_policy != QueueDrainPolicy::Auto
                || pending_tray > 0
                || live_fg_active
        } else {
            slot.slot_phase.is_busy()
                || slot.drain_policy != QueueDrainPolicy::Auto
                || pending_tray > 0
                || live_fg_all
                || hint_active
        };

    if must_enqueue {
        if matches!(
            mode,
            MainChatDecisionMode::TrayIfActiveOrEnqueue {
                require_idle: true,
                ..
            }
        ) {
            return Err(Error::Fenced);
        }
        if is_legacy_direct_only {
            return Ok(MainChatAdmissionOutcome::Conflict(
                MainChatConflictKind::BusyDirectDisallowed,
            ));
        }
        if !tray_compatible {
            return Ok(MainChatAdmissionOutcome::RejectedBusyPayload);
        }
        let raw_cmd = tray_cmd_opt.ok_or(Error::Invalid)?;
        let mut canonical_cmd = raw_cmd.clone();
        canonical_cmd.target_id = canonical_logical.clone();
        canonical_cmd.session_id = Some(canonical_logical.clone());
        let digest = body_sha256_hex(&canonical_cmd.body_text);

        let is_actively_running_or_stopping = !reserved
            && (slot.slot_phase.is_busy()
                || (slot.drain_policy == QueueDrainPolicy::Auto && (live_fg_all || hint_active)));
        let outcome = if !is_actively_running_or_stopping {
            // Idle + PausedAfterStop / PausedAfterFailure (or idle with backlog):
            // enqueue directly without flipping head to Stopping/Running and back!
            enqueue_while_paused_idle_in_tx(db, &canonical_cmd, &digest)?
        } else {
            let desired_head_state = if slot.slot_phase == ExecutionSlotPhase::Stopping {
                DeliveryHeadState::Stopping
            } else {
                DeliveryHeadState::Running
            };
            let desired_pending_approval = slot.slot_phase == ExecutionSlotPhase::AwaitingApproval;
            let head = match existing_head {
                Some(h)
                    if h.state == desired_head_state
                        && h.pending_approval == desired_pending_approval
                        && h.engine_kind == canonical_cmd.engine_kind
                        && h.supports_mid_turn_steer == canonical_cmd.supports_mid_turn_steer =>
                {
                    h
                }
                other => sync_delivery_head(
                    db,
                    &SyncHeadCmd {
                        scope: canonical_cmd.scope.clone(),
                        target_kind: DeliveryTargetKind::MainChat,
                        target_id: canonical_logical.clone(),
                        matter_id: None,
                        run_id: None,
                        session_id: Some(canonical_logical.clone()),
                        state: desired_head_state,
                        engine_kind: canonical_cmd.engine_kind,
                        supports_mid_turn_steer: canonical_cmd.supports_mid_turn_steer,
                        active_turn_id: other.and_then(|h| h.active_turn_id),
                        pending_approval: desired_pending_approval,
                        superseded_by_run_id: None,
                        now_ms: canonical_cmd.now_ms,
                    },
                )?,
            };
            insert_fresh_delivery_in_tx(db, &canonical_cmd, &head, &tray_attachments, &digest)?
        };
        let slot_revision = bump_slot_revision(
            db,
            scope,
            DeliveryTargetKind::MainChat,
            &canonical_logical,
            canonical_cmd.now_ms,
        )?;
        return Ok(MainChatAdmissionOutcome::QueuedTray {
            outcome: Box::new(outcome),
            slot_revision,
        });
    }

    // -------------------------------------------------------------------------
    // D13: New request — Truly Idle + Auto + Empty Queue + !hint_active
    // -------------------------------------------------------------------------
    if is_tray_if_active {
        return Ok(MainChatAdmissionOutcome::IdleDirectEligible {
            canonical_logical,
            bot_id,
        });
    }

    if is_tray_or_claim_idle {
        let raw_cmd = tray_cmd_opt.ok_or(Error::Invalid)?;
        let owner = raw_cmd
            .claim_owner
            .strip_prefix("main_chat:")
            .filter(|s| valid_nonempty_token(s))
            .ok_or(Error::Invalid)?;
        let mut canonical_cmd = raw_cmd.clone();
        canonical_cmd.target_id = canonical_logical.clone();
        canonical_cmd.session_id = Some(canonical_logical.clone());
        let digest = body_sha256_hex(&canonical_cmd.body_text);
        let head = match existing_head {
            Some(h) if h.state == DeliveryHeadState::Idle => h,
            _ => sync_delivery_head(
                db,
                &SyncHeadCmd {
                    scope: canonical_cmd.scope.clone(),
                    target_kind: DeliveryTargetKind::MainChat,
                    target_id: canonical_logical.clone(),
                    matter_id: None,
                    run_id: None,
                    session_id: Some(canonical_logical.clone()),
                    state: DeliveryHeadState::Idle,
                    engine_kind: canonical_cmd.engine_kind,
                    supports_mid_turn_steer: canonical_cmd.supports_mid_turn_steer,
                    active_turn_id: None,
                    pending_approval: false,
                    superseded_by_run_id: None,
                    now_ms: canonical_cmd.now_ms,
                },
            )?,
        };
        let outcome =
            insert_fresh_delivery_in_tx(db, &canonical_cmd, &head, &tray_attachments, &digest)?;
        let EnqueueDeliveryOutcome::ResumedInPlaceClaimed { row, head, .. } = outcome else {
            return Err(Error::Conflict);
        };
        let updated_slot = set_slot_phase(
            db,
            scope,
            DeliveryTargetKind::MainChat,
            &canonical_logical,
            ExecutionSlotPhase::Preparing,
            None,
            Some(false),
            Some(QueueDrainPolicy::Auto),
            Some(None),
            Some(owner),
            canonical_cmd.engine_kind,
            canonical_cmd.supports_mid_turn_steer,
            canonical_cmd.now_ms,
        )?;
        let fresh_head =
            get_delivery_head(db, scope, DeliveryTargetKind::MainChat, &canonical_logical)?
                .unwrap_or(head);
        return Ok(MainChatAdmissionOutcome::ClaimedDirect {
            row: Box::new(row),
            head: Box::new(fresh_head),
            slot: Box::new(updated_slot),
        });
    }

    // D13 Path A: Direct ordinary foreground admission in the same transaction.
    let sub = submission_opt.ok_or(Error::Invalid)?;
    let (attempt_id, input_ref) =
        insert_ordinary_foreground_in_tx(db, sub, &canonical_logical, message_opt)?;
    let slot_revision = if let Some(owner_epoch) = occupy_slot_on_direct {
        let (engine_kind, supports_steer) = tray_cmd_opt
            .map(|c| (c.engine_kind, c.supports_mid_turn_steer))
            .unwrap_or((DeliveryEngineKind::Peer, true));
        let updated_slot = set_slot_phase(
            db,
            scope,
            DeliveryTargetKind::MainChat,
            &canonical_logical,
            ExecutionSlotPhase::Preparing,
            Some(&format!("input-{}", sub.input)),
            Some(false),
            Some(QueueDrainPolicy::Auto),
            Some(None),
            Some(owner_epoch),
            engine_kind,
            supports_steer,
            sub.now,
        )?;
        updated_slot.state_revision
    } else {
        slot.state_revision
    };

    Ok(MainChatAdmissionOutcome::AdmittedDirect {
        attempt_id,
        input_ref,
        slot_revision,
    })
}

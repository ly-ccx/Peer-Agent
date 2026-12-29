//! Unified worker follow-up delivery, live-steer registry, and queue controls (ADR 175 §3–§7).
//!
//! Single kernel entry point `deliver_worker_message` consumed by:
//! - Built-in lead Bot (`message_session` / `send_agent_message`)
//! - External lead Bot Control MCP (`worker_send`)
//! - Native CLI (`peer worker send`)
//! - Desktop direct human input (`worker.delivery.send` / `worker.queue.*`)

use super::delivery_resume;
use super::*;
use peer_contract::worker_delivery::{
    BackgroundCoordSummaryWire, ExecutionSlotPhaseWire, QueueActionRequest, QueueActionResponse,
    QueueDrainPolicyWire, QueueListRequest, QueueListResponse, QueuedAttachmentMeta,
    QueuedMessageItem, WorkerDeliveryEngineKind, WorkerDeliveryIntent, WorkerDeliveryOutcomeKind,
    WorkerDeliveryTargetKind, WorkerQueueActionKind, WorkerSendRequest, WorkerSendResponse,
};
#[cfg(test)]
use peer_runtime::harness::worker::WorkerSteerCommand;
use peer_store::matter::v10::{ActorError, ActorErrorKind, Durability, MatterActor, actor_for};
use peer_store::matter::v11;
#[cfg(test)]
use peer_store::matter::v11::SteerReceipt;
use peer_store::matter::v11::{
    BackgroundCoordSummary, DeliveryEngineKind, DeliveryHeadState, DeliveryIntent, DeliveryMode,
    DeliverySenderKind, DeliveryTargetKind, EnqueueDeliveryCmd, EnqueueDeliveryOutcome,
    ExecutionSlotPhase, QueueActionCmd, QueueActionKind, QueueActionOutcome, QueueDrainPolicy,
    SyncHeadCmd, WorkerDeliveryHead, WorkerDeliveryRow,
};
#[cfg(test)]
use std::collections::HashMap;
use std::sync::Arc;
#[cfg(test)]
use std::sync::{Mutex, OnceLock};
#[cfg(test)]
use tokio::sync::mpsc;
#[cfg(test)]
use tokio::sync::oneshot;

/// Process-local live steer channels for active workers keyed by `(workspace_id, target_id)`.
#[cfg(test)]
type SteerRegistry = HashMap<(String, String), mpsc::UnboundedSender<WorkerSteerCommand>>;

#[cfg(test)]
fn live_steer_registry() -> &'static Mutex<SteerRegistry> {
    static REG: OnceLock<Mutex<SteerRegistry>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(test)]
pub(crate) struct LiveSteerGuard {
    key: (String, String),
    channel: mpsc::WeakUnboundedSender<WorkerSteerCommand>,
}

#[cfg(test)]
impl Drop for LiveSteerGuard {
    fn drop(&mut self) {
        // A replacement may already own this key in the same process.
        if let Some(channel) = self.channel.upgrade()
            && let Ok(mut reg) = live_steer_registry().lock()
            && reg
                .get(&self.key)
                .is_some_and(|tx| tx.same_channel(&channel))
        {
            reg.remove(&self.key);
        }
    }
}

#[cfg(test)]
pub(crate) fn register_live_steer_channel(
    workspace_id: &str,
    target_id: &str,
) -> (mpsc::UnboundedReceiver<WorkerSteerCommand>, LiveSteerGuard) {
    let (tx, rx) = mpsc::unbounded_channel();
    let channel = tx.downgrade();
    let key = (workspace_id.to_owned(), target_id.to_owned());
    match live_steer_registry().lock() {
        Ok(mut reg) => {
            reg.insert(key.clone(), tx);
        }
        Err(_) => peer_runtime::diagnostics::stderr_line(format_args!(
            "steer registration unavailable: poisoned registry"
        )),
    }
    (rx, LiveSteerGuard { key, channel })
}

#[cfg(test)]
pub(crate) fn try_dispatch_live_steer(
    workspace_id: &str,
    target_id: &str,
    delivery_id: String,
    text: String,
) -> Option<oneshot::Receiver<Result<(), &'static str>>> {
    let (ack_tx, ack_rx) = oneshot::channel();
    let cmd = WorkerSteerCommand {
        delivery_id,
        text,
        images: Vec::new(),
        ack_tx,
    };
    // Linearize lookup and the nonblocking send with registration changes.
    // Never hold this lock across a receipt, actor call or await.
    let Ok(reg) = live_steer_registry().lock() else {
        peer_runtime::diagnostics::stderr_line(format_args!(
            "steer lookup unavailable: poisoned registry"
        ));
        return None;
    };
    let tx = reg.get(&(workspace_id.to_owned(), target_id.to_owned()))?;
    tx.send(cmd).ok()?;
    Some(ack_rx)
}

/// Old public SDK entry. A clonable row cannot prove exclusive issuance,
/// so this entry neither sends nor settles. False only describes this call.
pub fn dispatch_steer_ticket(
    _actor: &Arc<MatterActor>,
    _ticket: &WorkerDeliveryRow,
    _turn: Option<String>,
) -> bool {
    false
}

pub fn map_target_kind(k: WorkerDeliveryTargetKind) -> DeliveryTargetKind {
    match k {
        WorkerDeliveryTargetKind::MatterRun => DeliveryTargetKind::MatterRun,
        WorkerDeliveryTargetKind::StandaloneWorker => DeliveryTargetKind::StandaloneWorker,
        WorkerDeliveryTargetKind::MainChat => DeliveryTargetKind::MainChat,
    }
}

pub fn unmap_target_kind(k: DeliveryTargetKind) -> WorkerDeliveryTargetKind {
    match k {
        DeliveryTargetKind::MatterRun => WorkerDeliveryTargetKind::MatterRun,
        DeliveryTargetKind::StandaloneWorker => WorkerDeliveryTargetKind::StandaloneWorker,
        DeliveryTargetKind::MainChat => WorkerDeliveryTargetKind::MainChat,
    }
}

pub fn map_intent(i: Option<WorkerDeliveryIntent>) -> DeliveryIntent {
    match i.unwrap_or(WorkerDeliveryIntent::Followup) {
        WorkerDeliveryIntent::Followup => DeliveryIntent::Followup,
        WorkerDeliveryIntent::Steer => DeliveryIntent::Steer,
        WorkerDeliveryIntent::Amend => DeliveryIntent::Amend,
        WorkerDeliveryIntent::Supplement => DeliveryIntent::Supplement,
    }
}

pub fn unmap_engine_kind(k: DeliveryEngineKind) -> WorkerDeliveryEngineKind {
    match k {
        DeliveryEngineKind::Peer => WorkerDeliveryEngineKind::Peer,
        DeliveryEngineKind::Codex => WorkerDeliveryEngineKind::Codex,
        DeliveryEngineKind::ClaudeCode => WorkerDeliveryEngineKind::ClaudeCode,
        DeliveryEngineKind::Acp => WorkerDeliveryEngineKind::Acp,
    }
}

pub fn unmap_slot_phase(p: ExecutionSlotPhase) -> ExecutionSlotPhaseWire {
    match p {
        ExecutionSlotPhase::Idle => ExecutionSlotPhaseWire::Idle,
        ExecutionSlotPhase::Preparing => ExecutionSlotPhaseWire::Preparing,
        ExecutionSlotPhase::StreamingOrTools => ExecutionSlotPhaseWire::StreamingOrTools,
        ExecutionSlotPhase::AwaitingApproval => ExecutionSlotPhaseWire::AwaitingApproval,
        ExecutionSlotPhase::Stopping => ExecutionSlotPhaseWire::Stopping,
        ExecutionSlotPhase::RecoveryBlocked => ExecutionSlotPhaseWire::RecoveryBlocked,
    }
}

pub fn unmap_drain_policy(p: QueueDrainPolicy) -> QueueDrainPolicyWire {
    match p {
        QueueDrainPolicy::Auto => QueueDrainPolicyWire::Auto,
        QueueDrainPolicy::PausedAfterStop => QueueDrainPolicyWire::PausedAfterStop,
        QueueDrainPolicy::PausedAfterFailure => QueueDrainPolicyWire::PausedAfterFailure,
    }
}

pub fn unmap_background_summary(b: BackgroundCoordSummary) -> BackgroundCoordSummaryWire {
    BackgroundCoordSummaryWire {
        active_workers: b.active_workers,
        ready_wakes: b.ready_wakes,
        pending_user_gates: b.pending_user_gates,
    }
}

pub fn unmap_delivery_mode(m: DeliveryMode) -> WorkerDeliveryOutcomeKind {
    match m {
        DeliveryMode::SteeredLive => WorkerDeliveryOutcomeKind::SteeredLive,
        DeliveryMode::QueuedTurnBoundary => WorkerDeliveryOutcomeKind::QueuedTurnBoundary,
        DeliveryMode::QueuedForNextTurn => WorkerDeliveryOutcomeKind::QueuedForNextTurn,
        DeliveryMode::ResumedInPlace => WorkerDeliveryOutcomeKind::ResumedInPlace,
        DeliveryMode::ContinuedWithContextHandoff => {
            WorkerDeliveryOutcomeKind::ContinuedWithContextHandoff
        }
    }
}

pub fn engine_kind_from_str(raw: &str) -> DeliveryEngineKind {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("codex") {
        DeliveryEngineKind::Codex
    } else if lower.contains("claude") {
        DeliveryEngineKind::ClaudeCode
    } else if lower.contains("acp") {
        DeliveryEngineKind::Acp
    } else {
        DeliveryEngineKind::Peer
    }
}

fn preview_for_text(text: &str, attachments: &[QueuedAttachmentMeta]) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        if let Some(first) = attachments.first() {
            if first.kind == "image" {
                return "[图片]".into();
            }
            return first.name.clone();
        }
        return String::new();
    }
    let single_line = trimmed
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let mut out = String::new();
    for (idx, ch) in single_line.chars().enumerate() {
        if idx >= 120 {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

// MatterActor::write must see an error to roll back the item. Do not put
// a failed receipt inside an Ok reply or turn a failed read into count zero.
fn delivery_write_error(error: peer_store::matter::v10::Error) -> ActorError {
    use peer_store::matter::v10::Error;
    let (kind, message) = match error {
        Error::Sql(sql) => {
            let kind = match sql.sqlite_error_code() {
                Some(rusqlite::ErrorCode::DatabaseBusy) => ActorErrorKind::Busy,
                Some(rusqlite::ErrorCode::DatabaseLocked) => ActorErrorKind::Locked,
                _ => ActorErrorKind::Store,
            };
            (kind, sql.to_string())
        }
        Error::Fenced => (ActorErrorKind::Fenced, "workspace_fenced".into()),
        Error::Version(v) => (ActorErrorKind::Schema(v), format!("unsupported_schema_{v}")),
        Error::Invalid => (ActorErrorKind::Invalid, "invalid_request".into()),
        other => (ActorErrorKind::Store, format!("{other:?}")),
    };
    ActorError { kind, message }
}

fn wire_count(n: usize) -> Result<u32, ActorError> {
    u32::try_from(n).map_err(|_| delivery_write_error(peer_store::matter::v10::Error::Corrupt))
}

// This is the count at admission. It cannot describe a later dispatch
// settlement or reconstruct a historical count for a repeated key.
fn enqueue_with_count(
    db: &rusqlite::Connection,
    cmd: &EnqueueDeliveryCmd,
    plan_head: Option<&SyncHeadCmd>,
) -> Result<(EnqueueDeliveryOutcome, u32), ActorError> {
    // A repeated key (including a mismatched payload) must not refresh the
    // head, change the active turn, or make the original receipt look new.
    if let Some(head) = plan_head
        && v11::get_delivery_by_id(db, &cmd.delivery_id)
            .map_err(delivery_write_error)?
            .is_none()
    {
        v11::sync_delivery_head(db, head).map_err(delivery_write_error)?;
    }
    let outcome = v11::enqueue_or_resume_delivery(db, cmd).map_err(delivery_write_error)?;
    // Do not commit a live claim under an envelope that cannot bind the
    // command to an execution generation. Roll back the plan sync as well.
    if matches!(&outcome, EnqueueDeliveryOutcome::SteerLiveTicket { .. }) {
        return Err(delivery_write_error(peer_store::matter::v10::Error::Fenced));
    }
    let count = match &outcome {
        EnqueueDeliveryOutcome::OperationConflict
        | EnqueueDeliveryOutcome::EffectUnknownRequiresAck
        | EnqueueDeliveryOutcome::SessionSuperseded { .. } => 0,
        _ => wire_count(
            v11::count_queued_for_target(db, &cmd.scope, cmd.target_kind, &cmd.target_id)
                .map_err(delivery_write_error)?,
        )?,
    };
    Ok((outcome, count))
}

// Assemble the action's own view before another item in the same commit
// can change it. A claimed item is visible but is not part of the count.
fn action_with_view(
    db: &rusqlite::Connection,
    cmd: &QueueActionCmd,
) -> Result<(QueueActionOutcome, v11::ProjectedSlotSnapshot, u32), ActorError> {
    let action = v11::apply_queue_action(db, cmd).map_err(delivery_write_error)?;
    if matches!(&action, QueueActionOutcome::Applied { affected: Some(row), .. }
        if row.delivery_status == v11::DeliveryStatus::Claimed
            && row.delivery_mode == Some(DeliveryMode::SteeredLive))
    {
        return Err(delivery_write_error(peer_store::matter::v10::Error::Fenced));
    }
    let view = v11::read_projected_slot_snapshot(db, &cmd.scope, cmd.target_kind, &cmd.target_id)
        .map_err(delivery_write_error)?;
    if view.slot.state_revision < 0 {
        return Err(delivery_write_error(
            peer_store::matter::v10::Error::Corrupt,
        ));
    }
    let queued = view
        .items
        .iter()
        .filter(|row| row.delivery_status == v11::DeliveryStatus::Queued)
        .count();
    if let QueueActionOutcome::Applied {
        remaining_count, ..
    }
    | QueueActionOutcome::AlreadyDispatched { remaining_count } = &action
        && *remaining_count != queued
    {
        return Err(delivery_write_error(
            peer_store::matter::v10::Error::Corrupt,
        ));
    }
    Ok((action, view, wire_count(queued)?))
}

/// Only the self-contained occurrence accepted by the scoped main composer
/// can be read back as an original. A locator is never resolved on this path.
pub fn complete_main_images(parts: &[QueuedAttachmentMeta]) -> bool {
    let mut ids = std::collections::HashSet::new();
    parts.len() <= crate::INPUT_ATTACHMENT_LIMIT
        && parts.iter().all(|part| {
            part.kind == "image"
                && part.path.is_none()
                && ids.insert(&part.id)
                && serde_json::to_value(part)
                    .is_ok_and(|value| crate::attachments::restored_upload(&value).is_ok())
        })
}

fn projected_steer_items(
    snap: &peer_store::matter::v11::ProjectedSlotSnapshot,
) -> (bool, Vec<QueuedMessageItem>) {
    let slot = &snap.slot;
    let head = snap.head.as_ref();
    let can_steer_live = slot.slot_phase == ExecutionSlotPhase::StreamingOrTools
        && slot
            .active_turn_id
            .as_deref()
            .is_some_and(|id| !id.trim().is_empty())
        && head.is_some_and(|h| {
            h.active_turn_id == slot.active_turn_id
                && h.state == DeliveryHeadState::Running
                && h.supports_mid_turn_steer
                && !h.pending_approval
        });
    let items = snap
        .items
        .iter()
        .map(|r| {
            let mut item = row_to_queued_item(r, head);
            item.can_steer_live &= can_steer_live;
            item
        })
        .collect();
    (can_steer_live, items)
}

pub fn row_to_queued_item(
    row: &WorkerDeliveryRow,
    head: Option<&WorkerDeliveryHead>,
) -> QueuedMessageItem {
    let parsed = serde_json::from_str::<Vec<QueuedAttachmentMeta>>(&row.attachments_json);
    let no_attachments = parsed.as_ref().is_ok_and(Vec::is_empty);
    let attachments = parsed.unwrap_or_default();
    let engine_kind = head.map_or(DeliveryEngineKind::Peer, |h| h.engine_kind);
    let supports_mid_turn_steer = head.is_some_and(|h| h.supports_mid_turn_steer);
    let can_steer_live = row.delivery_status == peer_store::matter::v11::DeliveryStatus::Queued
        && no_attachments
        && head.is_some_and(|h| {
            h.state == DeliveryHeadState::Running
                && h.supports_mid_turn_steer
                && !h.pending_approval
        });
    QueuedMessageItem {
        queue_id: row.delivery_id.clone(),
        target_kind: unmap_target_kind(row.target_kind),
        target_id: row.target_id.clone(),
        seq: row.seq.max(0) as u64,
        priority_rank: row.priority_rank,
        preview_text: preview_for_text(&row.body_text, &attachments),
        full_text: row.body_text.clone(),
        attachment_count: attachments.len() as u32,
        attachments,
        created_at_ms: row.created_at,
        can_steer_live,
        supports_mid_turn_steer,
        engine_kind: unmap_engine_kind(engine_kind),
        status: row.delivery_status.as_str().to_owned(),
        version: row.version.max(1) as u64,
    }
}

/// Validates every attachment stays within the workspace or canonical attachment root
/// and scans free text for secrets per ADR 143 D5 / ADR 175 §6.
pub fn validate_delivery_security(
    data_home: &Path,
    workspace_id: &str,
    text: &str,
    attachments: &[QueuedAttachmentMeta],
) -> Result<(), ProjectError> {
    if crate::memory_secret_reason(text).is_some() {
        return Err(ProjectError::code("coordination_sensitive_payload"));
    }
    if attachments.len() > peer_store::matter::v11::MAX_COALESCED_ATTACHMENTS {
        return Err(ProjectError::code("invalid_input"));
    }
    let att_root =
        peer_runtime::providers::canonical_attachment_files_root(data_home, workspace_id);
    for att in attachments {
        if let Some(path_str) = att.path.as_deref().filter(|s| !s.trim().is_empty()) {
            let p = Path::new(path_str);
            if !peer_policy::classify_path(p).is_allowed() {
                return Err(ProjectError::code("attachment_not_in_scope"));
            }
            if let Some(root) = att_root.as_deref()
                && p.exists()
                && let Ok(canon) = p.canonicalize()
                && !canon.starts_with(root)
                && !peer_policy::classify_path(&canon).is_allowed()
            {
                return Err(ProjectError::code("attachment_not_in_scope"));
            }
        }
    }
    Ok(())
}

impl SessionSupervisor {
    /// Select the existing scoped MainChat protocol for this Mac's local
    /// daily candidate. Worker origin stays a property of the catalog alone.
    pub fn uses_scoped_queue(&self, target: WorkerDeliveryTargetKind) -> Result<bool, ProjectError> {
        let isolated = peer_runtime::manifest::RuntimeInstanceStore::new(&self.data_home)
            .requires_worker_origin()
            .map_err(|error| ProjectError::code(error.code))?;
        Ok(isolated || (cfg!(all(target_os = "macos", feature = "local-daily"))
            && target == WorkerDeliveryTargetKind::MainChat))
    }

    pub(crate) fn reject_unbound_worker_write(&self, kind: WorkerDeliveryTargetKind) -> Result<(), ProjectError> {
        if kind != WorkerDeliveryTargetKind::MainChat
            && peer_runtime::manifest::RuntimeInstanceStore::new(&self.data_home)
                .requires_worker_origin()
                .map_err(|error| ProjectError::code(error.code))?
        {
            return Err(ProjectError::code("worker_delivery_unconfirmed"));
        }
        Ok(())
    }

    pub(crate) fn guard_worker_send(
        &self,
        kind: WorkerDeliveryTargetKind,
        workspace: &str,
        matter: Option<&str>,
        target: &str,
        epoch: Option<u64>,
        followup: bool,
    ) -> Result<(), ProjectError> {
        let Err(blocked) = self.reject_unbound_worker_write(kind) else {
            return Ok(());
        };
        if kind == WorkerDeliveryTargetKind::StandaloneWorker
            && followup
            && matter.is_none()
            && blocked.code == "worker_delivery_unconfirmed"
            && let Some(epoch) = epoch
            && let Some(original) = self.standalone_followup(workspace, target, epoch)
        {
            let Some(episode) = self.followup_episode(target, epoch) else {
                return Err(blocked);
            };
            let Some(receiver) = episode.peer_receiver(self, workspace) else {
                return Err(blocked);
            };
            let Some(_plan) = self.try_hold_standalone(&original) else {
                return Err(ProjectError::code("session_state_changed"));
            };
            if !original.matches_episode(&episode.key) || !original.matches_receiver(&receiver) {
                return Err(ProjectError::code("session_state_changed"));
            }
            let Some(_launch) = episode.try_hold_start(&self.data_home, workspace) else {
                return Err(blocked);
            };
            // Live execution and plan equality do not prove command consumption.
            return Err(blocked);
        }
        if kind == WorkerDeliveryTargetKind::MatterRun
            && followup
            && blocked.code == "worker_delivery_unconfirmed"
            && let (Some(matter), Some(epoch)) = (matter, epoch)
        {
            let store = super::checkpoint::worker_store(&self.data_home);
            let Some(receiver) = self
                .followup_episode(target, epoch)
                .and_then(|episode| episode.peer_receiver(self, workspace))
            else {
                return Err(blocked);
            };
            let query = peer_store::matter::MatterQuery::peer_worker_followup(
                matter,
                target,
                epoch,
                receiver.execution.conversation_id,
                receiver.admission,
            );
            if let Ok(original) = store.require(workspace, query) {
                // Screen stale launches before borrowing the writer. Release
                // all locks before the Actor wait. This can only rule out a
                // launch, never authorize a commit or prove a connection.
                {
                    let Ok(_transition) = self.transitions.try_lock() else {
                        return Err(blocked);
                    };
                    let Some(episode) = self
                        .followup_episode(target, epoch)
                        .filter(|episode| original.matches_episode(&episode.key))
                    else {
                        return Err(blocked);
                    };
                    let Some(_launch) = episode.try_hold_start(&self.data_home, workspace) else {
                        return Err(blocked);
                    };
                }
                store
                    .write(workspace, |tx| tx.verify_worker_followup(&original))
                    .map_err(|_| ProjectError::code("session_state_changed"))?;
            }
        }
        Err(blocked)
    }

    /// Unified single delivery kernel for all 4 callers (built-in lead, MCP `worker_send`,
    /// CLI `peer worker send`, desktop `worker.delivery.send`).
    pub fn deliver_worker_message(
        &self,
        req: &WorkerSendRequest,
        sender_kind: DeliverySenderKind,
        sender_ref: &str,
        forbid_model_ack_unknown: bool,
    ) -> Result<WorkerSendResponse, ProjectError> {
        if req.operation_id.trim().is_empty() || req.interrupt_current == Some(true) {
            return Err(ProjectError::code("UPGRADE_REQUIRED"));
        }
        self.guard_worker_send(
            req.target_kind, &req.workspace_id, req.matter_id.as_deref(), &req.target_id,
            req.expected_epoch, matches!(req.intent, None | Some(WorkerDeliveryIntent::Followup)),
        )?;
        let trimmed = req.text.trim();
        if trimmed.is_empty() && req.attachments.is_empty() {
            return Err(ProjectError::code("invalid_input"));
        }
        if req.text.len() > peer_store::matter::v11::MAX_DELIVERY_BODY_BYTES {
            return Err(ProjectError::code("invalid_input"));
        }
        if forbid_model_ack_unknown && req.ack_unknown_risk == Some(true) {
            return Err(ProjectError::code("EFFECT_UNKNOWN_REQUIRES_USER_ACK"));
        }
        validate_delivery_security(
            &self.data_home,
            &req.workspace_id,
            &req.text,
            &req.attachments,
        )?;

        let target_kind = map_target_kind(req.target_kind);
        let mut resolved_target_id = req.target_id.clone();
        let mut resolved_matter_id = req.matter_id.clone();
        let mut resolved_run_id: Option<String> = None;
        let mut resolved_session_id: Option<String> = None;
        let mut engine_kind = DeliveryEngineKind::Peer;
        let mut supports_mid_turn_steer = true;
        let mut write_mode = false;
        let mut plan_opt: Option<Value> = None;

        // Inspect existing plan metadata for worker targets to bind canonical run/session/engine/state.
        if matches!(
            target_kind,
            DeliveryTargetKind::MatterRun | DeliveryTargetKind::StandaloneWorker
        ) {
            let plan = self
                .find_plan_by_session(&req.workspace_id, &req.target_id)
                .or_else(|| {
                    self.list_workspace_plans(&req.workspace_id)
                        .into_iter()
                        .find(|p| {
                            p["planId"].as_str() == Some(req.target_id.as_str())
                                || crate::matter::spec_files::canonical_matter_run_id(p)
                                    == Some(req.target_id.as_str())
                        })
                });
            if let Some(p) = plan {
                if p["delegationOrigin"]["workerRuntimeSelection"].get("origin").is_some() {
                    // No legacy enqueue, resume or plan mutation for an isolated launch.
                    return Err(ProjectError::code("worker_delivery_unconfirmed"));
                }
                if let Some(superseded) = p["delegationOrigin"]["supersededBy"].as_str() {
                    return Ok(WorkerSendResponse {
                        ok: false,
                        delivery_id: req.operation_id.clone(),
                        target_kind: req.target_kind,
                        target_id: req.target_id.clone(),
                        outcome: WorkerDeliveryOutcomeKind::SessionSuperseded,
                        target_epoch: p["delegationOrigin"]["followUpEpoch"].as_u64().unwrap_or(0),
                        superseded_by: Some(superseded.to_owned()),
                        error_code: Some("SESSION_SUPERSEDED".into()),
                        error_message: Some(format!("supersededBy={superseded}")),
                        ..Default::default()
                    });
                }
                let current_epoch = p["delegationOrigin"]["followUpEpoch"].as_u64().unwrap_or(0);
                if let Some(exp) = req.expected_epoch
                    && exp != current_epoch
                {
                    return Err(ProjectError::new(
                        "follow_up_claimed",
                        format!("followUpEpoch={current_epoch}"),
                    ));
                }
                resolved_session_id = p["delegationOrigin"]["sessionId"]
                    .as_str()
                    .map(str::to_owned);
                if resolved_matter_id.is_none() {
                    resolved_matter_id = p["delegationOrigin"]["matterId"]
                        .as_str()
                        .map(str::to_owned);
                }
                if let Some(rid) = crate::matter::spec_files::canonical_matter_run_id(&p) {
                    resolved_run_id = Some(rid.to_owned());
                    if target_kind == DeliveryTargetKind::MatterRun {
                        resolved_target_id = rid.to_owned();
                    }
                }
                let runtime_kind =
                    p["delegationOrigin"]["workerRuntimeSelection"]["binding"]["runtimeKind"]
                        .as_str()
                        .or_else(|| p["delegationOrigin"]["executorKind"].as_str())
                        .unwrap_or("peer");
                engine_kind = engine_kind_from_str(runtime_kind);
                supports_mid_turn_steer = engine_kind.default_mid_turn_steer();
                write_mode = p["delegationOrigin"]["readOnly"] != json!(true);
                plan_opt = Some(p);
            }
        }

        let actor = actor_for(&self.data_home)
            .map_err(|_| ProjectError::code("MATTER_STORE_UNAVAILABLE"))?;
        let now_ms = chrono::Utc::now().timestamp_millis();

        let plan_head = plan_opt.as_ref().map(|plan| SyncHeadCmd {
            scope: req.workspace_id.clone(),
            target_kind,
            target_id: resolved_target_id.clone(),
            matter_id: if target_kind == DeliveryTargetKind::MatterRun {
                resolved_matter_id.clone()
            } else {
                None
            },
            run_id: resolved_run_id.clone(),
            session_id: resolved_session_id.clone(),
            state: delivery_resume::head_state_from_plan(plan),
            engine_kind,
            supports_mid_turn_steer,
            active_turn_id: plan["delegationOrigin"]["activeTurnId"]
                .as_str()
                .map(str::to_owned),
            pending_approval: plan["delegationOrigin"]["phase"] == "waiting_approval",
            superseded_by_run_id: plan["delegationOrigin"]["supersededBy"]
                .as_str()
                .map(str::to_owned),
            now_ms,
        });

        let attachments_json = serde_json::to_string(&req.attachments)
            .map_err(|_| ProjectError::code("invalid_input"))?;
        let cmd = EnqueueDeliveryCmd {
            delivery_id: req.operation_id.clone(),
            scope: req.workspace_id.clone(),
            target_kind,
            target_id: resolved_target_id.clone(),
            matter_id: if target_kind == DeliveryTargetKind::MatterRun {
                resolved_matter_id.clone()
            } else {
                None
            },
            run_id: resolved_run_id.clone(),
            session_id: resolved_session_id.clone(),
            sender_kind,
            sender_ref: sender_ref.to_owned(),
            intent: map_intent(req.intent),
            body_text: req.text.clone(),
            attachments_json,
            engine_kind,
            supports_mid_turn_steer,
            ack_unknown_risk: req.ack_unknown_risk.unwrap_or(false),
            interrupt_requested: req.interrupt_current.unwrap_or(false),
            write_mode,
            claim_owner: format!("supervisor:{}", std::process::id()),
            claim_ttl_ms: 120_000,
            now_ms,
        };
        let (outcome, queued_count) = actor
            .write(Durability::Strong, move |db| {
                Ok((enqueue_with_count(db, &cmd, plan_head.as_ref())?, false))
            })
            .map_err(|e| ProjectError::new("DELIVERY_STORE_ERROR", e.message))?;

        match outcome {
            // The old wire requires an original count, which cannot be
            // recovered from a mutable row. A replay grants no launch right.
            EnqueueDeliveryOutcome::Deduped { .. } | EnqueueDeliveryOutcome::SteerLiveTicket { .. } => {
                Err(ProjectError::code("DELIVERY_UNCONFIRMED"))
            }
            EnqueueDeliveryOutcome::QueuedForNextTurn { row, head, reason } => {
                Ok(WorkerSendResponse {
                    ok: true,
                    delivery_id: row.delivery_id,
                    target_kind: req.target_kind,
                    target_id: resolved_target_id,
                    outcome: WorkerDeliveryOutcomeKind::QueuedForNextTurn,
                    target_epoch: head.current_epoch.max(0) as u64,
                    queue_seq: Some(row.seq.max(0) as u64),
                    reason: Some(reason),
                    deduped: false,
                    queued_count,
                    ..Default::default()
                })
            }
            EnqueueDeliveryOutcome::QueuedTurnBoundary { row, head } => Ok(WorkerSendResponse {
                ok: true,
                delivery_id: row.delivery_id,
                target_kind: req.target_kind,
                target_id: resolved_target_id,
                outcome: WorkerDeliveryOutcomeKind::QueuedTurnBoundary,
                target_epoch: head.current_epoch.max(0) as u64,
                queue_seq: Some(row.seq.max(0) as u64),
                deduped: false,
                queued_count,
                ..Default::default()
            }),
            EnqueueDeliveryOutcome::ResumedInPlaceClaimed {
                row,
                head: _,
                new_epoch,
                ..
            } => {
                // Prepare in-place resume metadata on the plan so the scheduler picks up the
                // resumed run on the exact same run_id and workspace (ADR 175 §4).
                let decision = delivery_resume::prepare_in_place_resume(
                    self,
                    plan_opt.as_ref(),
                    &req.workspace_id,
                    &resolved_target_id,
                    new_epoch as u64,
                    &row.body_text,
                    engine_kind,
                );
                let (outcome_kind, native_session_id, reason, summary_bytes) = match decision {
                    delivery_resume::ResumePlanDecision::NativeResume { native_session_id } => (
                        WorkerDeliveryOutcomeKind::ResumedInPlace,
                        native_session_id,
                        None,
                        None,
                    ),
                    delivery_resume::ResumePlanDecision::ContextHandoff {
                        reason,
                        summary_bytes,
                    } => (
                        WorkerDeliveryOutcomeKind::ContinuedWithContextHandoff,
                        None,
                        Some(reason),
                        Some(summary_bytes as u64),
                    ),
                };
                Ok(WorkerSendResponse {
                    ok: true,
                    delivery_id: row.delivery_id,
                    target_kind: req.target_kind,
                    target_id: resolved_target_id,
                    outcome: outcome_kind,
                    target_epoch: new_epoch.max(0) as u64,
                    queue_seq: Some(row.seq.max(0) as u64),
                    native_session_id,
                    reason,
                    summary_bytes,
                    deduped: false,
                    queued_count,
                    ..Default::default()
                })
            }
            EnqueueDeliveryOutcome::SessionSuperseded {
                superseded_by_run_id,
            } => Ok(WorkerSendResponse {
                ok: false,
                delivery_id: req.operation_id.clone(),
                target_kind: req.target_kind,
                target_id: resolved_target_id,
                outcome: WorkerDeliveryOutcomeKind::SessionSuperseded,
                superseded_by: Some(superseded_by_run_id.clone()),
                error_code: Some("SESSION_SUPERSEDED".into()),
                error_message: Some(format!("supersededBy={superseded_by_run_id}")),
                ..Default::default()
            }),
            EnqueueDeliveryOutcome::EffectUnknownRequiresAck => Ok(WorkerSendResponse {
                ok: false,
                delivery_id: req.operation_id.clone(),
                target_kind: req.target_kind,
                target_id: resolved_target_id,
                outcome: WorkerDeliveryOutcomeKind::EffectUnknownRequiresAck,
                error_code: Some("EFFECT_UNKNOWN_REQUIRES_ACK".into()),
                error_message: Some(
                    "Write-mode run ended with unknown side effects; explicit user acknowledgement is required before continuing."
                        .into(),
                ),
                ..Default::default()
            }),
            EnqueueDeliveryOutcome::OperationConflict => Ok(WorkerSendResponse {
                ok: false,
                delivery_id: req.operation_id.clone(),
                target_kind: req.target_kind,
                target_id: resolved_target_id,
                outcome: WorkerDeliveryOutcomeKind::OperationConflict,
                error_code: Some("OPERATION_CONFLICT".into()),
                error_message: Some(
                    "Operation ID was already used with a different payload or target.".into(),
                ),
                ..Default::default()
            }),
        }
    }

    pub fn list_worker_queue(
        &self,
        req: &QueueListRequest,
        scoped_registration: Option<&str>,
    ) -> Result<QueueListResponse, ProjectError> {
        use peer_store::matter::v10::actor::send_record;
        let scoped = match scoped_registration {
            Some(registration) if self.uses_scoped_queue(req.target_kind)? => Some(registration),
            _ => None,
        };
        let snap = match (scoped, req.target_kind) {
            (Some(registration), WorkerDeliveryTargetKind::MatterRun) => {
                super::checkpoint::worker_store(&self.data_home).require(
                    &req.workspace_id, peer_store::matter::MatterQuery::scoped_matter_queue(
                        registration.into(), req.target_id.clone(),
                    ),
                ).map_err(|_| ProjectError::code("QUEUE_UNAVAILABLE"))?
            }
            (Some(registration), WorkerDeliveryTargetKind::StandaloneWorker) => {
                super::checkpoint::worker_store(&self.data_home).require(
                    &req.workspace_id, peer_store::matter::MatterQuery::scoped_standalone_queue(
                        registration.into(), req.target_id.clone(),
                    ),
                ).map_err(|_| ProjectError::code("QUEUE_UNAVAILABLE"))?
            }
            (Some(registration), WorkerDeliveryTargetKind::MainChat) =>
                send_record::read_controlled_desktop_queue(
                    &self.data_home, req.workspace_id.clone(), registration.into(), req.target_id.clone(),
                ).map_err(|e| ProjectError::new("DELIVERY_STORE_ERROR", e.message))?,
            _ => send_record::read_current_queue(
                &self.data_home, req.workspace_id.clone(), map_target_kind(req.target_kind), req.target_id.clone(),
            ).map_err(|e| ProjectError::new("DELIVERY_STORE_ERROR", e.message))?,
        };
        let (can_steer_live, items) = projected_steer_items(&snap);
        if scoped.is_some() && req.target_kind == WorkerDeliveryTargetKind::MainChat {
            // The Store verified the original fingerprint in this snapshot.
            // V1 display projection alone can drop undecodable attachments
            // or clamp a missing version. Neither can become custody evidence.
            for (row, item) in snap.items.iter().zip(&items) {
                if row.version <= 0 || row.seq <= 0
                    || (row.delivery_status == v11::DeliveryStatus::Queued
                        && (!complete_main_images(&item.attachments)
                            || !serde_json::to_string(&item.attachments)
                                .is_ok_and(|raw| raw == row.attachments_json)))
                {
                    return Err(ProjectError::code("QUEUE_UNAVAILABLE"));
                }
            }
        }
        let head = snap.head;
        let slot = snap.slot;
        let engine_kind = head
            .as_ref()
            .map_or(DeliveryEngineKind::Peer, |h| h.engine_kind);
        let supports_mid_turn_steer = head.as_ref().is_some_and(|h| h.supports_mid_turn_steer);
        Ok(QueueListResponse {
            ok: true,
            workspace_id: req.workspace_id.clone(),
            target_kind: req.target_kind,
            target_id: req.target_id.clone(),
            engine_kind: unmap_engine_kind(engine_kind),
            supports_mid_turn_steer,
            can_steer_live,
            head_state: head
                .as_ref()
                .map_or_else(|| "idle".into(), |h| h.state.as_str().to_owned()),
            current_epoch: head.as_ref().map_or(0, |h| h.current_epoch.max(0) as u64),
            items,
            slot_phase: Some(unmap_slot_phase(slot.slot_phase)),
            active_turn_id: slot.active_turn_id,
            has_visible_text: Some(slot.has_visible_text),
            drain_policy: Some(unmap_drain_policy(slot.drain_policy)),
            drain_pause_reason: slot.pause_reason,
            state_revision: Some(slot.state_revision.max(0) as u64),
            background: Some(unmap_background_summary(snap.background)),
        })
    }

    pub fn execute_worker_queue_action(
        &self,
        req: &QueueActionRequest,
        _sender_ref: &str,
    ) -> Result<QueueActionResponse, ProjectError> {
        // V1 has no ordered membership or slot/turn precondition. Never
        // reconstruct either from a later queue, nor fabricate an operation key.
        if req.operation_id.as_deref().is_none_or(|k| k.trim().is_empty())
            || req.interrupt_current == Some(true)
        {
            return Err(ProjectError::code("UPGRADE_REQUIRED"));
        }
        self.reject_unbound_worker_write(req.target_kind)?;
        let row_version = || req.expected_version
            .and_then(|v| i64::try_from(v).ok()).filter(|v| *v > 0)
            .ok_or_else(|| ProjectError::code("UPGRADE_REQUIRED"));
        let target_kind = map_target_kind(req.target_kind);
        let now_ms = chrono::Utc::now().timestamp_millis();

        if let WorkerQueueActionKind::Edit = req.action
            && let Some(new_text) = req.new_text.as_deref()
            && crate::memory_secret_reason(new_text).is_some()
        {
            return Err(ProjectError::code("coordination_sensitive_payload"));
        }

        let action = match req.action {
            WorkerQueueActionKind::SendNow => QueueActionKind::SendNow {
                delivery_id: req
                    .queue_id
                    .clone()
                    .ok_or_else(|| ProjectError::code("invalid_input"))?,
                expected_version: row_version()?,
                interrupt_current: req.interrupt_current.unwrap_or(false),
            },
            WorkerQueueActionKind::SendAll | WorkerQueueActionKind::WithdrawToEdit => {
                return Err(ProjectError::code("UPGRADE_REQUIRED"));
            }
            WorkerQueueActionKind::Cancel => QueueActionKind::Cancel {
                delivery_id: req
                    .queue_id
                    .clone()
                    .ok_or_else(|| ProjectError::code("invalid_input"))?,
                expected_version: row_version()?,
            },
            WorkerQueueActionKind::Edit => QueueActionKind::Edit {
                delivery_id: req
                    .queue_id
                    .clone()
                    .ok_or_else(|| ProjectError::code("invalid_input"))?,
                expected_version: row_version()?,
                new_body_text: req
                    .new_text
                    .clone()
                    .ok_or_else(|| ProjectError::code("invalid_input"))?,
            },
            WorkerQueueActionKind::ResumeQueue => QueueActionKind::ResumeQueue,
        };

        let cmd = QueueActionCmd {
            scope: req.workspace_id.clone(),
            target_kind,
            target_id: req.target_id.clone(),
            claim_owner: format!("supervisor:{}", std::process::id()),
            claim_ttl_ms: 120_000,
            now_ms,
            action,
        };
        let actor = actor_for(&self.data_home)
            .map_err(|_| ProjectError::code("MATTER_STORE_UNAVAILABLE"))?;
        let (res, snap_after, remaining_count) = actor
            .write(Durability::Strong, move |db| {
                Ok((action_with_view(db, &cmd)?, false))
            })
            .map_err(|e| ProjectError::new("DELIVERY_STORE_ERROR", e.message))?;
        let (_, items) = projected_steer_items(&snap_after);
        let slot_after = snap_after.slot;

        match res {
            QueueActionOutcome::Applied {
                affected,
                restored_text,
                restored_attachments_json,
                ..
            } => {
                let delivery_mode = affected.as_ref()
                    .and_then(|r| r.delivery_mode)
                    .map(unmap_delivery_mode);
                let restored_attachments: Vec<QueuedAttachmentMeta> = restored_attachments_json
                    .as_deref()
                    .and_then(|raw| serde_json::from_str(raw).ok())
                    .unwrap_or_default();
                Ok(QueueActionResponse {
                    ok: true,
                    status: "applied".into(),
                    delivery_mode,
                    restored_text,
                    restored_attachments,
                    remaining_count,
                    items,
                    drain_policy: Some(unmap_drain_policy(slot_after.drain_policy)),
                    state_revision: Some(slot_after.state_revision as u64),
                    ..Default::default()
                })
            }
            QueueActionOutcome::AlreadyDispatched { .. } => Ok(QueueActionResponse {
                ok: false,
                status: "already_dispatched".into(),
                remaining_count,
                items,
                error_code: Some("ALREADY_DISPATCHED".into()),
                error_message: Some("该消息刚开始执行".into()),
                ..Default::default()
            }),
            QueueActionOutcome::LimitExceeded { reason } => Ok(QueueActionResponse {
                ok: false,
                status: "limit_exceeded".into(),
                remaining_count,
                items,
                error_code: Some("SEND_ALL_LIMIT_EXCEEDED".into()),
                error_message: Some(reason),
                ..Default::default()
            }),
            QueueActionOutcome::NotFound => Ok(QueueActionResponse {
                ok: false,
                status: "not_found".into(),
                remaining_count,
                items,
                error_code: Some("NOT_FOUND".into()),
                error_message: Some("排队消息不存在".into()),
                ..Default::default()
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use peer_store::matter::v10::actor_for;
    use peer_store::matter::v11::SteerReceipt;
    use peer_store::matter::v11::{
        DeliveryEngineKind, DeliveryHeadState, DeliveryIntent, DeliveryMode, DeliverySenderKind,
        DeliveryTargetKind, EnqueueDeliveryCmd, EnqueueDeliveryOutcome, QueueActionCmd,
        QueueActionKind, QueueActionOutcome, SettleOrContinueCmd, SettleOrContinueOutcome,
        SyncHeadCmd, WorkerEpochResultRow,
    };

    /// 4-engine × 5-state (20-cell) parameterized delivery matrix + Codex turn/steer race
    /// fallback + Claude/ACP in-flight tool safety + EffectUnknown ack gate (ADR 175 §9).
    #[test]
    fn r45g_four_engines_five_states_20_cell_delivery_matrix() {
        use peer_store::matter::v10::{Fence, MatterKernelV10, Operation, Run};
        let dir = tempfile::tempdir().unwrap();
        let mut k = MatterKernelV10::open_live(dir.path()).unwrap();
        let logical = k
            .initialize_workspace(
                Fence {
                    workspace: "ws-matrix",
                    owner: "test-host",
                    generation: 1,
                    now: 900,
                },
                60_000,
                "bot-matrix",
            )
            .unwrap();
        let engines = [
            ("peer", DeliveryEngineKind::Peer, true),
            ("codex", DeliveryEngineKind::Codex, true),
            ("claude", DeliveryEngineKind::ClaudeCode, false),
            ("acp", DeliveryEngineKind::Acp, false),
        ];
        #[derive(Clone, Copy)]
        enum CellState {
            RunningIdle,
            RunningInTool,
            ApprovalPending,
            Settled,
            EffectUnknown,
        }
        let states = [
            CellState::RunningIdle,
            CellState::RunningInTool,
            CellState::ApprovalPending,
            CellState::Settled,
            CellState::EffectUnknown,
        ];

        // Seed real matters + matter_runs rows so STRICT v11 foreign-key & triggers are fully exercised.
        for (eng_name, _, _) in engines {
            for s_idx in 0..states.len() {
                let target_id = format!("run-{eng_name}-{s_idx}");
                let matter_id = format!("m-{eng_name}-{s_idx}");
                k.initialize_run(
                    Operation {
                        fence: Fence {
                            workspace: "ws-matrix",
                            owner: "test-host",
                            generation: 1,
                            now: 950,
                        },
                        key: &format!("init-{eng_name}-{s_idx}"),
                    },
                    &logical,
                    Run {
                        matter: &matter_id,
                        run: &target_id,
                        epoch: 0,
                        version: 1,
                    },
                    &format!("sess-{eng_name}-{s_idx}"),
                    &serde_json::json!({
                        "deliveryContract": "code_patch",
                        "executionMode": "write",
                        "isolation": "worktree"
                    }),
                    60_000,
                )
                .unwrap();
            }
        }
        drop(k);
        let actor = actor_for(dir.path()).unwrap();

        let mut cells_verified = 0usize;
        for (eng_name, eng, supports_steer) in engines {
            for (s_idx, cell) in states.iter().enumerate() {
                let target_id = format!("run-{eng_name}-{s_idx}");
                let matter_id = format!("m-{eng_name}-{s_idx}");
                let (head_state, pending_approval) = match cell {
                    CellState::RunningIdle | CellState::RunningInTool => {
                        (DeliveryHeadState::Running, false)
                    }
                    CellState::ApprovalPending => (DeliveryHeadState::Running, true),
                    CellState::Settled => (DeliveryHeadState::Settled, false),
                    CellState::EffectUnknown => (DeliveryHeadState::EffectUnknown, false),
                };
                actor
                    .sync_delivery_head(SyncHeadCmd {
                        scope: "ws-matrix".into(),
                        target_kind: DeliveryTargetKind::MatterRun,
                        target_id: target_id.clone(),
                        matter_id: Some(matter_id.clone()),
                        run_id: Some(target_id.clone()),
                        session_id: Some(format!("sess-{eng_name}-{s_idx}")),
                        engine_kind: eng,
                        supports_mid_turn_steer: supports_steer,
                        state: head_state,
                        active_turn_id: (head_state == DeliveryHeadState::Running)
                            .then(|| format!("turn-{eng_name}-{s_idx}")),
                        pending_approval,
                        superseded_by_run_id: None,
                        now_ms: 1000,
                    })
                    .unwrap();

                let out = actor
                    .enqueue_or_resume_delivery(EnqueueDeliveryCmd {
                        delivery_id: format!("op-{eng_name}-{s_idx}"),
                        scope: "ws-matrix".into(),
                        target_kind: DeliveryTargetKind::MatterRun,
                        target_id: target_id.clone(),
                        matter_id: Some(matter_id.clone()),
                        run_id: Some(target_id.clone()),
                        session_id: Some(format!("sess-{eng_name}-{s_idx}")),
                        sender_kind: DeliverySenderKind::User,
                        sender_ref: "user:desktop".into(),
                        intent: DeliveryIntent::Followup,
                        body_text: format!("check {eng_name} {s_idx}"),
                        attachments_json: "[]".into(),
                        engine_kind: eng,
                        supports_mid_turn_steer: supports_steer,
                        ack_unknown_risk: false,
                        interrupt_requested: false,
                        write_mode: true,
                        claim_owner: "test-host".into(),
                        claim_ttl_ms: 30_000,
                        now_ms: 1010,
                    })
                    .unwrap();

                match cell {
                    CellState::RunningIdle
                    | CellState::RunningInTool
                    | CellState::ApprovalPending => {
                        // Running turns ALWAYS enqueue first (anti-reordering rule)!
                        let row = match out {
                            EnqueueDeliveryOutcome::QueuedForNextTurn { row, .. }
                            | EnqueueDeliveryOutcome::QueuedTurnBoundary { row, .. } => row,
                            other => {
                                panic!("cell {eng_name}/{s_idx} expected Queued, got {other:?}")
                            }
                        };
                        // Verify SendNow behavior per engine + approval state.
                        let act = actor
                            .apply_queue_action(QueueActionCmd {
                                scope: "ws-matrix".into(),
                                target_kind: DeliveryTargetKind::MatterRun,
                                target_id: target_id.clone(),
                                claim_owner: "test-host".into(),
                                claim_ttl_ms: 30_000,
                                action: QueueActionKind::SendNow {
                                    delivery_id: row.delivery_id.clone(),
                                    expected_version: row.version,
                                    interrupt_current: false,
                                },
                                now_ms: 1020,
                            })
                            .unwrap();
                        let QueueActionOutcome::Applied {
                            steer_live_ticket,
                            affected,
                            ..
                        } = act
                        else {
                            panic!("expected Applied on SendNow for {eng_name}/{s_idx}");
                        };
                        if supports_steer && !pending_approval {
                            assert!(
                                steer_live_ticket,
                                "{eng_name} without approval must allow live steer ticket"
                            );
                            if eng == DeliveryEngineKind::Codex {
                                // Simulate `runtime_steer_turn_ended` race fallback -> cleanly requeued at top priority!
                                let ticket = affected.unwrap();
                                let expected = actor
                                    .read_projected_slot_snapshot(
                                        "ws-matrix",
                                        DeliveryTargetKind::MatterRun,
                                        &target_id,
                                    )
                                    .unwrap()
                                    .head
                                    .unwrap()
                                    .active_turn_id;
                                actor
                                    .settle_steer(
                                        ticket.clone(),
                                        expected.clone(),
                                        SteerReceipt::NotDispatched,
                                        1025,
                                    )
                                    .unwrap();
                                assert!(
                                    actor
                                        .settle_steer(
                                            ticket,
                                            expected,
                                            SteerReceipt::Accepted,
                                            1026
                                        )
                                        .is_err()
                                );
                                let next = actor
                                    .try_settle_or_continue(SettleOrContinueCmd {
                                        scope: "ws-matrix".into(),
                                        target_kind: DeliveryTargetKind::MatterRun,
                                        target_id: target_id.clone(),
                                        claim_owner: "test-host".into(),
                                        claim_ttl_ms: 30_000,
                                        now_ms: 1030,
                                        max_batch: 1,
                                    })
                                    .unwrap();
                                assert!(matches!(
                                    next,
                                    SettleOrContinueOutcome::ContinueWithClaimed { claimed, .. }
                                    if claimed.len() == 1
                                ));
                            }
                        } else {
                            // Claude Code / ACP / ApprovalPending MUST NEVER issue silent kill/live steer!
                            assert!(
                                !steer_live_ticket,
                                "{eng_name} (approval={pending_approval}) must NOT live steer"
                            );
                            assert_eq!(
                                affected.as_ref().and_then(|r| r.delivery_mode),
                                Some(DeliveryMode::QueuedForNextTurn)
                            );
                        }
                    }
                    CellState::Settled => {
                        let EnqueueDeliveryOutcome::ResumedInPlaceClaimed { new_epoch, .. } = out
                        else {
                            panic!("cell {eng_name}/Settled expected ResumedInPlaceClaimed");
                        };
                        assert_eq!(new_epoch, 1);
                        // Epoch 1 result persists to `worker_epoch_results` & tracks parent_notified!
                        let res_id = format!("epres-{eng_name}-1");
                        let saved = actor
                            .record_worker_epoch_result(WorkerEpochResultRow {
                                result_id: res_id.clone(),
                                scope: "ws-matrix".into(),
                                matter_id: matter_id.clone(),
                                run_id: target_id.clone(),
                                session_id: format!("sess-{eng_name}-{s_idx}"),
                                target_epoch: 1,
                                triggered_by: "user_direct_followup".into(),
                                source_delivery_ids_json: "[]".into(),
                                evidence_digest: "ev-1".into(),
                                execution_outcome: "completed".into(),
                                report_artifact_path: Some("report-e1.md".into()),
                                report_artifact_sha256: None,
                                delivery_mode: DeliveryMode::ResumedInPlace,
                                parent_notified: false,
                                ended_at: 2000,
                            })
                            .unwrap();
                        assert_eq!(saved.target_epoch, 1);
                        assert!(actor.mark_epoch_result_parent_notified(res_id).unwrap());
                    }
                    CellState::EffectUnknown => {
                        // Without explicit user ack, MUST reject!
                        assert!(matches!(
                            out,
                            EnqueueDeliveryOutcome::EffectUnknownRequiresAck
                        ));
                        // With explicit user ack, resumes cleanly!
                        let acked = actor
                            .enqueue_or_resume_delivery(EnqueueDeliveryCmd {
                                delivery_id: format!("op-{eng_name}-{s_idx}-acked"),
                                scope: "ws-matrix".into(),
                                target_kind: DeliveryTargetKind::MatterRun,
                                target_id: target_id.clone(),
                                matter_id: Some(matter_id.clone()),
                                run_id: Some(target_id.clone()),
                                session_id: Some(format!("sess-{eng_name}-{s_idx}")),
                                sender_kind: DeliverySenderKind::User,
                                sender_ref: "user:desktop".into(),
                                intent: DeliveryIntent::Followup,
                                body_text: "user acked continue".into(),
                                attachments_json: "[]".into(),
                                engine_kind: eng,
                                supports_mid_turn_steer: supports_steer,
                                ack_unknown_risk: true,
                                interrupt_requested: false,
                                write_mode: true,
                                claim_owner: "test-host".into(),
                                claim_ttl_ms: 30_000,
                                now_ms: 1050,
                            })
                            .unwrap();
                        assert!(matches!(
                            acked,
                            EnqueueDeliveryOutcome::ResumedInPlaceClaimed { new_epoch: 1, .. }
                        ));
                    }
                }
                cells_verified += 1;
            }
        }
        assert_eq!(cells_verified, 20);
    }
}

#[cfg(test)]
mod u13_settlement {
    use super::*;
    use peer_store::matter::v11::{DeliveryStatus, ProjectedSlotSnapshot, get_delivery_by_id};
    use rusqlite::{Connection, OpenFlags};

    const KIND: DeliveryTargetKind = DeliveryTargetKind::StandaloneWorker;

    fn seed(actor: &MatterActor, target: &str, turn: &str) {
        let now = chrono::Utc::now().timestamp_millis();
        actor
            .sync_delivery_head(SyncHeadCmd {
                scope: "u13".into(),
                target_kind: KIND,
                target_id: target.into(),
                matter_id: None,
                run_id: Some(target.into()),
                session_id: Some(target.into()),
                state: DeliveryHeadState::Running,
                engine_kind: DeliveryEngineKind::Codex,
                supports_mid_turn_steer: true,
                active_turn_id: Some(turn.into()),
                pending_approval: false,
                superseded_by_run_id: None,
                now_ms: now,
            })
            .unwrap();
        actor
            .set_slot_phase(
                "u13".into(),
                KIND,
                target.into(),
                ExecutionSlotPhase::StreamingOrTools,
                Some(turn.into()),
                Some(true),
                Some(QueueDrainPolicy::Auto),
                None,
                Some("owner".into()),
                DeliveryEngineKind::Codex,
                true,
                now,
            )
            .unwrap();
    }

    fn send(
        home: &Path,
        target: &str,
        key: &str,
        intent: WorkerDeliveryIntent,
    ) -> WorkerSendResponse {
        SessionSupervisor::new(home, None)
            .deliver_worker_message(
                &WorkerSendRequest {
                    workspace_id: "u13".into(),
                    target_kind: WorkerDeliveryTargetKind::StandaloneWorker,
                    target_id: target.into(),
                    operation_id: key.into(),
                    text: format!("body-{key}"),
                    intent: Some(intent),
                    ..Default::default()
                },
                DeliverySenderKind::User,
                "owner:desktop",
                false,
            )
            .unwrap()
    }

    fn cold(actor: &MatterActor, key: &str) -> WorkerDeliveryRow {
        let db =
            Connection::open_with_flags(actor.db_path(), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        get_delivery_by_id(&db, key).unwrap().unwrap()
    }

    fn view(actor: &MatterActor, target: &str) -> ProjectedSlotSnapshot {
        actor
            .read_projected_slot_snapshot("u13", KIND, target)
            .unwrap()
    }

    async fn wait_for_reply(actor: &MatterActor, before: &peer_store::matter::v10::ActorStats) {
        // All other commands have returned. Only the original ack waiter can finish a write.
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                let after = actor.stats();
                if after.ops_committed != before.ops_committed
                    || after.ops_failed != before.ops_failed
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("original steer settlement did not finish");
    }

    #[test]
    fn rejected_unbound_live_command_preserves_the_independent_followup_and_attachment() {
        let home = tempfile::tempdir().unwrap();
        let actor = actor_for(home.path()).unwrap();
        let supervisor = SessionSupervisor::new(home.path(), None);
        seed(&actor, "ordinary", "turn");
        let (mut channel, _guard) = register_live_steer_channel("u13", "ordinary");
        let mut request = WorkerSendRequest {
            workspace_id: "u13".into(), target_kind: WorkerDeliveryTargetKind::StandaloneWorker,
            target_id: "ordinary".into(), operation_id: "bare".into(), text: " body ".into(),
            intent: Some(WorkerDeliveryIntent::Steer), ..Default::default()
        };
        let submit = |r: &WorkerSendRequest| {
            supervisor.deliver_worker_message(r, DeliverySenderKind::User, "owner:desktop", false)
        };
        let before = view(&actor, "ordinary");
        assert!(submit(&request).is_err());
        assert_eq!(view(&actor, "ordinary"), before);
        assert!(channel.try_recv().is_err());
        request.operation_id = "independent".into();
        request.attachments.push(QueuedAttachmentMeta {
            id: "doc".into(), name: "doc.txt".into(), kind: "file".into(),
            size_bytes: Some(4), ..Default::default()
        });
        let first = submit(&request).unwrap();
        assert_eq!(first.outcome, WorkerDeliveryOutcomeKind::QueuedForNextTurn);
        assert_eq!(first.queued_count, 1);
        let row = cold(&actor, "independent");
        assert_eq!(row.attachments_json, serde_json::to_string(&request.attachments).unwrap());
        assert_eq!(row.body_text, request.text);
        let next = send(home.path(), "ordinary", "successor", WorkerDeliveryIntent::Followup);
        assert_eq!(next.queued_count, 2);
        assert_eq!(cold(&actor, "independent"), row);
        assert!(channel.try_recv().is_err());
        peer_store::matter::v10::evict_actor(home.path());
    }

    #[tokio::test]
    async fn item_counts_exclude_live_claim_and_preserve_attachment_and_successor() {
        let home = tempfile::tempdir().unwrap();
        let actor = actor_for(home.path()).unwrap();
        let target = "item-count";
        seed(&actor, target, "turn");
        let (mut rx, _guard) = register_live_steer_channel("u13", target);
        let pending = send(
            home.path(),
            target,
            "held-item",
            WorkerDeliveryIntent::Steer,
        );
        let cmd = rx.try_recv().unwrap();
        assert_eq!(cmd.delivery_id, pending.delivery_id);
        let claim = cold(&actor, "held-item");
        assert_eq!(claim.delivery_status, DeliveryStatus::Claimed);

        let supervisor = SessionSupervisor::new(home.path(), None);
        let request = WorkerSendRequest {
            workspace_id: "u13".into(),
            target_kind: WorkerDeliveryTargetKind::StandaloneWorker,
            target_id: target.into(),
            operation_id: "with-file".into(),
            text: " keep spaces ".into(),
            intent: Some(WorkerDeliveryIntent::Steer),
            attachments: vec![QueuedAttachmentMeta {
                id: "note".into(),
                name: "note.txt".into(),
                kind: "file".into(),
                size_bytes: Some(4),
                ..Default::default()
            }],
            ..Default::default()
        };
        let submit = |req: &WorkerSendRequest| {
            supervisor
                .deliver_worker_message(req, DeliverySenderKind::User, "owner:desktop", false)
                .unwrap()
        };
        let first = submit(&request);
        assert_eq!(first.outcome, WorkerDeliveryOutcomeKind::QueuedForNextTurn);
        assert_eq!(first.queued_count, 1);
        let source = cold(&actor, "with-file");
        assert_eq!(source.body_text, request.text);
        assert_eq!(
            source.attachments_json,
            serde_json::to_string(&request.attachments).unwrap()
        );
        let baseline = view(&actor, target);
        for _ in 0..2 {
            assert!(submit(&request).deduped);
        }
        let mut mismatch = request.clone();
        mismatch.attachments[0].id = "other".into();
        assert_eq!(
            submit(&mismatch).outcome,
            WorkerDeliveryOutcomeKind::OperationConflict
        );
        assert_eq!(view(&actor, target), baseline);
        let cancel = |id: &str| {
            supervisor
                .execute_worker_queue_action(
                    &QueueActionRequest {
                        workspace_id: "u13".into(),
                        target_kind: request.target_kind,
                        target_id: target.into(),
                        action: WorkerQueueActionKind::Cancel,
                        expected_version: Some(source.version as u64),
                        queue_id: Some(id.into()),
                        ..Default::default()
                    },
                    "owner:desktop",
                )
                .unwrap()
        };
        let missing = cancel("absent");
        assert_eq!(missing.status, "not_found");
        assert_eq!(missing.items.len(), 2);
        assert_eq!(missing.remaining_count, 1);
        let successor = send(home.path(), target, "after", WorkerDeliveryIntent::Followup);
        assert_eq!(successor.queued_count, 2);
        let removed = cancel("after");
        assert!(removed.ok);
        assert_eq!(removed.remaining_count, 1);
        assert_eq!(
            removed.state_revision,
            Some(baseline.slot.state_revision as u64 + 2)
        );
        assert_eq!(removed.items.len(), 2);
        assert_eq!(removed.items[1].attachments, request.attachments);
        assert_eq!(cold(&actor, "held-item"), claim);
        assert_eq!(cold(&actor, "with-file"), source);
        assert_eq!(first.queued_count, 1);
        assert!(rx.try_recv().is_err());
        let stats = actor.stats();
        cmd.ack_tx.send(Ok(())).unwrap();
        wait_for_reply(&actor, &stats).await;
        assert_eq!(
            cold(&actor, "held-item").delivery_status,
            DeliveryStatus::SteeredLive
        );
        assert_eq!(view(&actor, target).items, [source]);
        assert!(rx.try_recv().is_err());
        peer_store::matter::v10::evict_actor(home.path());
    }

    #[test]
    fn replay_and_payload_conflict_cannot_refresh_the_head_or_advance_the_slot() {
        let home = tempfile::tempdir().unwrap();
        let actor = actor_for(home.path()).unwrap();
        let target = "plan-replay";
        seed(&actor, target, "original-turn");
        let first = send(
            home.path(),
            target,
            "original",
            WorkerDeliveryIntent::Followup,
        );
        let before = view(&actor, target);
        let source = cold(&actor, "original");
        let now_ms = source.updated_at + 1;
        let plan = SyncHeadCmd {
            scope: source.scope.clone(),
            target_kind: KIND,
            target_id: target.into(),
            matter_id: None,
            run_id: Some(target.into()),
            session_id: Some(target.into()),
            state: DeliveryHeadState::Settled,
            engine_kind: DeliveryEngineKind::Codex,
            supports_mid_turn_steer: true,
            active_turn_id: None,
            pending_approval: false,
            superseded_by_run_id: None,
            now_ms,
        };
        let mut cmd = EnqueueDeliveryCmd {
            delivery_id: source.delivery_id.clone(),
            scope: source.scope.clone(),
            target_kind: KIND,
            target_id: target.into(),
            matter_id: None,
            run_id: source.run_id.clone(),
            session_id: Some(target.into()),
            sender_kind: source.sender_kind,
            sender_ref: source.sender_ref.clone(),
            intent: source.intent,
            body_text: source.body_text.clone(),
            attachments_json: source.attachments_json.clone(),
            engine_kind: plan.engine_kind,
            supports_mid_turn_steer: true,
            ack_unknown_risk: false,
            interrupt_requested: false,
            write_mode: false,
            claim_owner: "supervisor:1".into(),
            claim_ttl_ms: 120_000,
            now_ms,
        };
        let submit = |cmd: EnqueueDeliveryCmd| {
            let head = plan.clone();
            actor
                .write(Durability::Strong, move |db| {
                    Ok((enqueue_with_count(db, &cmd, Some(&head))?, false))
                })
                .unwrap()
        };
        let (same, count) = submit(cmd.clone());
        assert!(matches!(same, EnqueueDeliveryOutcome::Deduped { .. }));
        assert_eq!(first.queued_count, count);
        cmd.body_text.push('!');
        assert_eq!(submit(cmd).0, EnqueueDeliveryOutcome::OperationConflict);
        assert_eq!(view(&actor, target), before);
        assert_eq!(cold(&actor, "original"), source);
        peer_store::matter::v10::evict_actor(home.path());
    }

    #[test]
    fn item_count_overflow_is_not_zero_or_truncated() {
        assert_eq!(wire_count(u32::MAX as usize).unwrap(), u32::MAX);
        if let Some(overflow) = (u32::MAX as usize).checked_add(1) {
            assert!(wire_count(overflow).is_err());
        }
    }

    #[tokio::test]
    async fn old_guard_and_late_ack_leave_replacement_and_its_ticket_intact() {
        let home = tempfile::tempdir().unwrap();
        let actor = actor_for(home.path()).unwrap();
        let target = "replace";
        seed(&actor, target, "old");
        let (mut old_rx, old_guard) = register_live_steer_channel("u13", target);
        let response = send(home.path(), target, "old-key", WorkerDeliveryIntent::Steer);
        assert!(response.ok);
        let old = old_rx.try_recv().unwrap();
        assert_eq!(old.delivery_id, "old-key");
        let old_ticket = cold(&actor, "old-key");
        assert_eq!(old_ticket.delivery_status, DeliveryStatus::Claimed);

        seed(&actor, target, "next");
        let (mut next_rx, _next_guard) = register_live_steer_channel("u13", target);
        drop(old_guard);
        let next = send(home.path(), target, "next-key", WorkerDeliveryIntent::Steer);
        assert!(next.ok);
        let current = next_rx
            .try_recv()
            .expect("old guard removed the replacement");
        assert_eq!(current.delivery_id, "next-key");
        assert!(old_rx.try_recv().is_err());
        let current_ticket = cold(&actor, "next-key");
        assert_eq!(current_ticket.delivery_status, DeliveryStatus::Claimed);
        let before = view(&actor, target);
        assert_eq!(before.slot.active_turn_id.as_deref(), Some("next"));
        let (can_steer, items) = projected_steer_items(&before);
        assert!(can_steer);
        assert_eq!(items.len(), 2);
        assert!(items.iter().all(|item| !item.can_steer_live));
        let stats = actor.stats();
        old.ack_tx.send(Ok(())).unwrap();
        wait_for_reply(&actor, &stats).await;
        assert_eq!(actor.stats().ops_failed, stats.ops_failed + 1);
        assert_eq!(view(&actor, target), before);
        assert_eq!(cold(&actor, "old-key"), old_ticket);
        assert_eq!(cold(&actor, "next-key"), current_ticket);

        let stats = actor.stats();
        current.ack_tx.send(Ok(())).unwrap();
        wait_for_reply(&actor, &stats).await;
        let done = cold(&actor, "next-key");
        assert_eq!(done.delivery_status, DeliveryStatus::SteeredLive);
        assert_eq!(done.acked_turn_id.as_deref(), Some("next"));
        assert_eq!(done.version, current_ticket.version + 1);
        assert_eq!(
            view(&actor, target).slot.state_revision,
            before.slot.state_revision + 1
        );
        assert_eq!(cold(&actor, "old-key"), old_ticket);
        assert!(next_rx.try_recv().is_err());
        peer_store::matter::v10::evict_actor(home.path());
    }

    #[tokio::test]
    async fn earlier_acceptance_survives_later_closed_channel_and_replay() {
        let home = tempfile::tempdir().unwrap();
        let actor = actor_for(home.path()).unwrap();
        let target = "accepted";
        seed(&actor, target, "live");
        let (mut rx, _guard) = register_live_steer_channel("u13", target);
        let first = send(home.path(), target, "once", WorkerDeliveryIntent::Steer);
        assert!(first.ok);
        let cmd = rx.try_recv().unwrap();
        let ticket = cold(&actor, "once");
        assert_eq!(cmd.delivery_id, ticket.delivery_id);
        assert_eq!(ticket.delivery_status, DeliveryStatus::Claimed);
        let revision = view(&actor, target).slot.state_revision;
        rx.close();
        let stats = actor.stats();
        cmd.ack_tx.send(Ok(())).unwrap();
        // No yield on this current-thread runtime. Acceptance precedes the failed
        // send, but the earlier receipt has not yet reached the actor.
        assert!(
            try_dispatch_live_steer(
                "u13",
                target,
                ticket.delivery_id.clone(),
                ticket.body_text.clone()
            )
            .is_none()
        );
        assert_eq!(cold(&actor, "once"), ticket);
        wait_for_reply(&actor, &stats).await;
        let done = cold(&actor, "once");
        assert_eq!(done.delivery_status, DeliveryStatus::SteeredLive);
        assert_eq!(done.acked_turn_id.as_deref(), Some("live"));
        assert_eq!(done.version, ticket.version + 1);
        let replay = send(home.path(), target, "once", WorkerDeliveryIntent::Steer);
        assert!(replay.ok && replay.deduped);
        assert_eq!(cold(&actor, "once"), done);
        assert_eq!(view(&actor, target).slot.state_revision, revision + 1);
        assert!(rx.try_recv().is_err());
        peer_store::matter::v10::evict_actor(home.path());
    }

    #[tokio::test]
    async fn lost_ack_blocks_only_its_target_and_closed_peer_requeues_once() {
        let home = tempfile::tempdir().unwrap();
        let actor = actor_for(home.path()).unwrap();
        seed(&actor, "uncertain", "live-a");
        seed(&actor, "independent", "live-b");
        let (mut rx, _guard) = register_live_steer_channel("u13", "uncertain");
        let (other, _other_guard) = register_live_steer_channel("u13", "independent");
        drop(other);
        assert!(send(home.path(), "uncertain", "a", WorkerDeliveryIntent::Steer).ok);
        let original = cold(&actor, "a");
        let cmd = rx.try_recv().unwrap();
        assert_eq!(cmd.delivery_id, original.delivery_id);
        let stats = actor.stats();
        drop(cmd.ack_tx);
        wait_for_reply(&actor, &stats).await;
        let blocked = view(&actor, "uncertain");
        assert_eq!(blocked.slot.slot_phase, ExecutionSlotPhase::RecoveryBlocked);
        assert_eq!(
            blocked.slot.pause_reason.as_deref(),
            Some("delivery_unconfirmed")
        );
        assert_eq!(blocked.items.as_slice(), std::slice::from_ref(&original));
        assert_eq!(original.delivery_status, DeliveryStatus::Claimed);

        let first = send(
            home.path(),
            "independent",
            "b0",
            WorkerDeliveryIntent::Followup,
        );
        assert_eq!(first.queued_count, 1);
        let q0 = cold(&actor, "b0");
        let projection = view(&actor, "independent");
        let revision = projection.slot.state_revision;
        let mut malformed = projection.clone();
        malformed.items[0].attachments_json = "[{}]".into();
        assert!(!projected_steer_items(&malformed).1[0].can_steer_live);
        let mut stale = projection;
        stale.slot.active_turn_id = Some("stale".into());
        let (eligible, items) = projected_steer_items(&stale);
        assert!(!eligible && !items[0].can_steer_live);
        let reply = send(
            home.path(),
            "independent",
            "b1",
            WorkerDeliveryIntent::Steer,
        );
        let row = cold(&actor, "b1");
        let after = view(&actor, "independent");
        assert_eq!(row.delivery_status, DeliveryStatus::Queued);
        assert_eq!(row.delivery_mode, Some(DeliveryMode::ResumedInPlace));
        assert_eq!(row.version, 2);
        assert!(row.claim_owner.is_none() && row.claim_lease_until.is_none());
        assert_eq!(after.slot.state_revision, revision + 2);
        assert_eq!(after.items, [row, q0]);
        assert!(reply.ok);
        assert_eq!(reply.outcome, WorkerDeliveryOutcomeKind::QueuedForNextTurn);
        assert_eq!(reply.queued_count, 2);
        assert_eq!(cold(&actor, "a"), original);
        assert_eq!(view(&actor, "uncertain"), blocked);
        assert!(rx.try_recv().is_err());
        peer_store::matter::v10::evict_actor(home.path());
    }

    #[test]
    fn isolated_catalog_rejects_both_worker_routes_before_plan_or_queue_creation() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("new");
        let store = peer_runtime::manifest::RuntimeInstanceStore::create_isolated_worker_root(&root)
            .unwrap();
        let supervisor = SessionSupervisor::new(&root, None);
        let before = store.list().unwrap().revision;
        let database = root.join(peer_store::matter::MATTER_DATABASE);
        assert!(!database.exists());
        for target_kind in [WorkerDeliveryTargetKind::StandaloneWorker, WorkerDeliveryTargetKind::MatterRun] {
            for intent in [WorkerDeliveryIntent::Followup, WorkerDeliveryIntent::Steer] {
                let request = WorkerSendRequest {
                    workspace_id: "ws".into(), target_id: "missing".into(), target_kind,
                    operation_id: "same".into(), text: "  original  ".into(), intent: Some(intent),
                    attachments: ["first", "next"].map(|id| QueuedAttachmentMeta {
                        id: id.into(), name: "same.png".into(), kind: "image".into(),
                        ..Default::default()
                    }).to_vec(),
                    ..Default::default()
                };
                for _ in 0..2 {
                    let error = supervisor.deliver_worker_message(&request, DeliverySenderKind::User,
                        "owner:desktop", false).unwrap_err();
                    assert_eq!(error.code, "worker_delivery_unconfirmed");
                }
            }
            use WorkerQueueActionKind::*;
            for action in [SendNow, SendAll, Cancel, Edit, WithdrawToEdit, ResumeQueue] {
                let request = QueueActionRequest {
                    workspace_id: "ws".into(), target_id: "missing".into(), target_kind, action,
                    queue_id: Some("same".into()), operation_id: Some("control".into()),
                    expected_version: Some(1), ..Default::default()
                };
                assert_eq!(supervisor.execute_worker_queue_action(&request, "owner:desktop")
                    .unwrap_err().code, "worker_delivery_unconfirmed");
            }
            assert!(!database.exists());
            assert_eq!(store.list().unwrap().revision, before);
        }
    }

    #[test]
    fn n5_current_writer_claim_requeues_once_and_rejects_late_acceptance() {
        use peer_store::matter::v10::{Fence, MatterKernelV10};
        let home = tempfile::tempdir().unwrap();
        let now = chrono::Utc::now().timestamp_millis();
        {
            let mut kernel = MatterKernelV10::open_live(home.path()).unwrap();
            kernel.initialize_workspace(
                Fence { workspace: "u13", owner: "owner", generation: 1, now },
                now + 600_000, "bot-u13",
            ).unwrap();
        }
        let actor = actor_for(home.path()).unwrap();
        seed(&actor, "active", "original");
        let first = send(home.path(), "active", "first", WorkerDeliveryIntent::Followup);
        assert_eq!(first.queued_count, 1);
        let before = cold(&actor, "first");
        let claim = actor.apply_queue_action(QueueActionCmd {
            scope: "u13".into(), target_kind: KIND, target_id: "active".into(),
            claim_owner: format!("supervisor:{}", std::process::id()), claim_ttl_ms: 120_000,
            now_ms: chrono::Utc::now().timestamp_millis(),
            action: QueueActionKind::SendNow {
                delivery_id: before.delivery_id.clone(), expected_version: before.version,
                interrupt_current: false,
            },
        }).unwrap();
        let QueueActionOutcome::Applied {
            affected: Some(ticket), steer_live_ticket: true, expected_turn_id, ..
        } = claim else { panic!("did not reach original claim") };
        assert_eq!(expected_turn_id.as_deref(), Some("original"));
        assert_eq!(ticket.delivery_status, DeliveryStatus::Claimed);
        assert_eq!(ticket.version, before.version + 1);
        assert_eq!(cold(&actor, "first"), ticket);
        let claimed = view(&actor, "active");
        actor.settle_steer(ticket.clone(), expected_turn_id.clone(),
            SteerReceipt::NotDispatched, ticket.updated_at).unwrap();
        let queued = cold(&actor, "first");
        assert_eq!(queued.delivery_status, DeliveryStatus::Queued);
        assert_eq!(queued.version, ticket.version + 1);
        assert!(queued.claim_owner.is_none());
        let settled = view(&actor, "active");
        assert_eq!(settled.slot.state_revision, claimed.slot.state_revision + 1);
        for answer in [SteerReceipt::NotDispatched, SteerReceipt::Accepted] {
            assert!(actor.settle_steer(ticket.clone(), expected_turn_id.clone(),
                answer, ticket.updated_at + 1).is_err());
            assert_eq!(cold(&actor, "first"), queued);
            assert_eq!(view(&actor, "active"), settled);
        }
    }

    // N5 with the original writer precondition. Keep the original case below
    // intact, including the assertion reached when the precondition is absent.
    #[test]
    fn active_writer_reclaim_rejects_old_receipt_and_expired_claim() {
        let home = tempfile::tempdir().unwrap();
        {
            use peer_store::matter::v10::{Fence, MatterKernelV10};
            let now = chrono::Utc::now().timestamp_millis();
            let mut kernel = MatterKernelV10::open_live(home.path()).unwrap();
            kernel.initialize_workspace(
                Fence { workspace: "u13", owner: "owner", generation: 1, now },
                now + 600_000, "bot-u13",
            ).unwrap();
        }
        let actor = actor_for(home.path()).unwrap();
        let target = "reclaim";
        seed(&actor, target, "same");
        let first = send(home.path(), target, "row", WorkerDeliveryIntent::Followup);
        assert_eq!(first.queued_count, 1);
        let claim = |version| {
            let action = QueueActionKind::SendNow {
                delivery_id: "row".into(),
                expected_version: version,
                interrupt_current: false,
            };
            let outcome = actor
                .apply_queue_action(QueueActionCmd {
                    scope: "u13".into(),
                    target_kind: KIND,
                    target_id: target.into(),
                    claim_owner: format!("supervisor:{}", std::process::id()),
                    claim_ttl_ms: 120_000,
                    now_ms: chrono::Utc::now().timestamp_millis(),
                    action,
                })
                .unwrap();
            let QueueActionOutcome::Applied {
                affected: Some(row),
                steer_live_ticket: true,
                expected_turn_id,
                ..
            } = outcome
            else {
                panic!("expected fresh claim")
            };
            assert_eq!(expected_turn_id.as_deref(), Some("same"));
            assert_eq!(cold(&actor, "row"), row);
            row
        };
        let old = claim(cold(&actor, "row").version);
        // The fixture owns both calls. There is no dispatch before this settlement.
        actor
            .settle_steer(
                old.clone(),
                Some("same".into()),
                SteerReceipt::NotDispatched,
                old.updated_at,
            )
            .unwrap();
        let queued = cold(&actor, "row");
        assert_eq!(queued.delivery_status, DeliveryStatus::Queued);
        let new = claim(queued.version);
        assert_eq!(new.target_epoch, old.target_epoch);
        assert_eq!(new.claim_owner, old.claim_owner);
        assert_eq!(new.version, old.version + 2);
        let before = view(&actor, target);
        let stats = actor.stats();
        assert!(
            actor
                .settle_steer(
                    old,
                    Some("same".into()),
                    SteerReceipt::Accepted,
                    new.updated_at
                )
                .is_err()
        );
        assert_eq!(cold(&actor, "row"), new);
        let expired = actor
            .settle_steer(
                new.clone(),
                Some("same".into()),
                SteerReceipt::NotDispatched,
                new.claim_lease_until.unwrap(),
            )
            .unwrap_err();
        assert_eq!(
            expired.kind,
            peer_store::matter::v10::ActorErrorKind::Fenced
        );
        assert_eq!(actor.stats().ops_failed, stats.ops_failed + 2);
        assert_eq!(cold(&actor, "row"), new);
        assert_eq!(view(&actor, target), before);
        peer_store::matter::v10::evict_actor(home.path());
    }

    #[test]
    fn same_epoch_reclaim_rejects_old_receipt_and_expired_claim() {
        let home = tempfile::tempdir().unwrap();
        let actor = actor_for(home.path()).unwrap();
        let target = "reclaim";
        seed(&actor, target, "same");
        let first = send(home.path(), target, "row", WorkerDeliveryIntent::Followup);
        assert_eq!(first.queued_count, 1);
        let claim = |version| {
            let action = QueueActionKind::SendNow {
                delivery_id: "row".into(),
                expected_version: version,
                interrupt_current: false,
            };
            let outcome = actor
                .apply_queue_action(QueueActionCmd {
                    scope: "u13".into(),
                    target_kind: KIND,
                    target_id: target.into(),
                    claim_owner: format!("supervisor:{}", std::process::id()),
                    claim_ttl_ms: 120_000,
                    now_ms: chrono::Utc::now().timestamp_millis(),
                    action,
                })
                .unwrap();
            let QueueActionOutcome::Applied {
                affected: Some(row),
                steer_live_ticket: true,
                expected_turn_id,
                ..
            } = outcome
            else {
                panic!("expected fresh claim")
            };
            assert_eq!(expected_turn_id.as_deref(), Some("same"));
            assert_eq!(cold(&actor, "row"), row);
            row
        };
        let old = claim(cold(&actor, "row").version);
        // The fixture owns both calls. There is no dispatch before this settlement.
        actor
            .settle_steer(
                old.clone(),
                Some("same".into()),
                SteerReceipt::NotDispatched,
                old.updated_at,
            )
            .unwrap();
        let queued = cold(&actor, "row");
        assert_eq!(queued.delivery_status, DeliveryStatus::Queued);
        let new = claim(queued.version);
        assert_eq!(new.target_epoch, old.target_epoch);
        assert_eq!(new.claim_owner, old.claim_owner);
        assert_eq!(new.version, old.version + 2);
        let before = view(&actor, target);
        let stats = actor.stats();
        assert!(
            actor
                .settle_steer(
                    old,
                    Some("same".into()),
                    SteerReceipt::Accepted,
                    new.updated_at
                )
                .is_err()
        );
        assert_eq!(cold(&actor, "row"), new);
        let expired = actor
            .settle_steer(
                new.clone(),
                Some("same".into()),
                SteerReceipt::NotDispatched,
                new.claim_lease_until.unwrap(),
            )
            .unwrap_err();
        assert_eq!(
            expired.kind,
            peer_store::matter::v10::ActorErrorKind::Fenced
        );
        assert_eq!(actor.stats().ops_failed, stats.ops_failed + 2);
        assert_eq!(cold(&actor, "row"), new);
        assert_eq!(view(&actor, target), before);
        peer_store::matter::v10::evict_actor(home.path());
    }
}

#[cfg(test)]
mod matter_tests;

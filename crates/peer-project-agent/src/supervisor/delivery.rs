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
    if matches!(&outcome, EnqueueDeliveryOutcome::SteerLiveTicket { .. })
        || (cmd.target_kind == DeliveryTargetKind::MatterRun
            && matches!(
                &outcome,
                EnqueueDeliveryOutcome::ResumedInPlaceClaimed { .. }
            ))
    {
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
        main_original: None,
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
        self.route_worker_message(
            req,
            sender_kind,
            sender_ref,
            forbid_model_ack_unknown,
            None,
            || Some(()),
        )
    }

    pub(super) fn route_worker_message<G>(
        &self,
        req: &WorkerSendRequest,
        sender_kind: DeliverySenderKind,
        sender_ref: &str,
        forbid_model_ack_unknown: bool,
        desktop: Option<&peer_contract::delivery_receipt::ContinuationOrigin>,
        pin: impl FnOnce() -> Option<G>,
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
                    resolved_run_id = Some(p["checkpointRun"].as_str().unwrap_or(rid).to_owned());
                    if target_kind == DeliveryTargetKind::MatterRun {
                        resolved_target_id = rid.to_owned();
                    }
                }
                if (target_kind == DeliveryTargetKind::MatterRun)
                    != p["delegationOrigin"]["matterId"].is_string()
                    || p["delegationOrigin"]["workspaceId"] != req.workspace_id
                    || resolved_matter_id.as_deref() != p["delegationOrigin"]["matterId"].as_str()
                {
                    return Err(ProjectError::code("session_state_changed"));
                }
                engine_kind = super::redispatch::engine(&p)?;
                supports_mid_turn_steer = engine_kind.default_mid_turn_steer();
                write_mode = p["delegationOrigin"]["readOnly"] != json!(true);
                plan_opt = Some(p);
            } else if target_kind == DeliveryTargetKind::MatterRun {
                return Err(ProjectError::code("session_state_changed"));
            }
        }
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
        if target_kind == DeliveryTargetKind::MatterRun
            && let (Some(plan), Some(head)) = (plan_opt.as_ref(), plan_head.as_ref())
            && (head.state == DeliveryHeadState::Settled
                || plan["sessionExecution"]["endedAt"].is_string())
        {
            return self.reserve_matter_followup(req, plan, &cmd, desktop, pin);
        }
        // A click on a settled thread is never reinterpreted as a live steer.
        if desktop.is_some() {
            return Err(ProjectError::code("session_state_changed"));
        }
        let active = if target_kind == DeliveryTargetKind::MatterRun {
            let origin = &plan_opt
                .as_ref()
                .ok_or_else(|| ProjectError::code("session_state_changed"))?["delegationOrigin"];
            let epoch = origin["followUpEpoch"]
                .as_u64()
                .ok_or_else(|| ProjectError::code("session_state_changed"))?;
            let generation = origin["executionGeneration"]
                .as_str()
                .ok_or_else(|| ProjectError::code("session_state_changed"))?;
            Some((epoch, generation.to_owned()))
        } else {
            None
        };
        let actor = actor_for(&self.data_home)
            .map_err(|_| ProjectError::code("MATTER_STORE_UNAVAILABLE"))?;
        let (outcome, queued_count) = actor
            .write(Durability::Strong, move |db| {
                if let Some((epoch, generation)) = &active {
                    cmd.verify_active_worker(db, *epoch, generation)
                        .map_err(delivery_write_error)?;
                }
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
                // Standalone continuation only. A settled task needs an independent
                // physical reservation before the scheduler can admit another turn.
                let decision = delivery_resume::prepare_in_place_resume(
                    self,
                    plan_opt.as_ref(),
                    &req.workspace_id,
                    &resolved_target_id,
                    new_epoch as u64,
                    &row.body_text,
                    engine_kind,
                )?;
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
        let (can_steer_live, mut items) = projected_steer_items(&snap);
        if scoped.is_some() && req.target_kind == WorkerDeliveryTargetKind::MainChat {
            // The Store verified the original fingerprint in this snapshot.
            // V1 display projection alone can drop undecodable attachments
            // or clamp a missing version. Neither can become custody evidence.
            for (row, item) in snap.items.iter().zip(&mut items) {
                // Never emit local input handles or quotes in a broadcast.
                // Only the scoped read above can prove custody of this material.
                if let Some(original) =
                    peer_contract::worker_delivery::MainChatOriginal::decode(&row.attachments_json)
                {
                    item.attachments = original.previews();
                    item.attachment_count = item.attachments.len() as u32;
                    item.preview_text = preview_for_text(&row.body_text, &item.attachments);
                    if row.version <= 0 || row.seq <= 0 || !original.matches(item) {
                        return Err(ProjectError::code("QUEUE_UNAVAILABLE"));
                    }
                    item.main_original = Some(original);
                    continue;
                }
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
mod tests;

#[cfg(test)]
mod u13_settlement;

#[cfg(test)]
mod matter_tests;

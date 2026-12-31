//! Strongly typed JSON-RPC handlers for ADR 175/176 worker follow-up delivery,
//! unified `TurnSchedulerActor` execution slots (`MainChat`, `MatterRun`,
//! `StandaloneWorker`), versioned zero-polling `worker.queue.delta` pushes,
//! atomic `finalize_and_advance`, and startup reconciliation.

use crate::{project_host::ProjectHostRuntime, protocol::RpcError, server::ServerContext};
use peer_contract::worker_delivery::{
    QueueActionRequest, QueueActionResponse, QueueDeltaNotification, QueueListRequest,
    QueueListResponse, WorkerDeliveryOutcomeKind, WorkerDeliveryTargetKind, WorkerQueueActionKind,
    WorkerSendRequest, WorkerSendResponse,
};
use peer_project_agent::{
    SubmitInputRequest,
    supervisor::delivery::{
        map_target_kind, row_to_queued_item, unmap_background_summary, unmap_drain_policy,
        unmap_engine_kind, unmap_slot_phase,
    },
};
use peer_runtime::diagnostics::stderr_line;
use peer_store::matter::v10::actor_for;
use peer_store::matter::v11::{
    DeliveryEngineKind, DeliveryHeadState, DeliveryIntent, DeliverySenderKind, DeliveryTargetKind,
    EnqueueDeliveryCmd, EnqueueDeliveryOutcome, ExecutionSlotPhase, FinalizeAndAdvanceCmd,
    FinalizeAndAdvanceOutcome, FinalizeTurnDisposition,
};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

static QUEUE_DELTA_REV: AtomicU64 = AtomicU64::new(1);

fn next_delta_revision(slot_revision: i64) -> u64 {
    let mono = QUEUE_DELTA_REV.fetch_add(1, Ordering::Relaxed);
    mono.max(slot_revision.max(0) as u64)
}

pub(crate) fn resolve_workspace_engine(
    host: &ProjectHostRuntime,
    workspace_id: &str,
    conversation_id: Option<&str>,
) -> (DeliveryEngineKind, bool) {
    let map_kind = |kind: peer_protocol::runtime_harness::RuntimeKind| match kind {
        peer_protocol::runtime_harness::RuntimeKind::Peer => DeliveryEngineKind::Peer,
        peer_protocol::runtime_harness::RuntimeKind::Codex => DeliveryEngineKind::Codex,
        peer_protocol::runtime_harness::RuntimeKind::ClaudeCode => DeliveryEngineKind::ClaudeCode,
        peer_protocol::runtime_harness::RuntimeKind::Acp => DeliveryEngineKind::Acp,
    };
    let conv_engine = conversation_id
        .and_then(|cid| {
            host.host()
                .resolve_conversation_runtime_selection(workspace_id, cid)
                .ok()
        })
        .map(|sel| map_kind(sel.binding.kind));
    let engine = conv_engine
        .or_else(|| {
            host.host()
                .profiles()
                .read(workspace_id)
                .and_then(|p| p.runtime_binding)
                .map(|b| map_kind(b.kind))
        })
        .unwrap_or(DeliveryEngineKind::Peer);
    (engine, engine.default_mid_turn_steer())
}

pub(crate) fn resolve_main_chat_conversation_id(
    host: &ProjectHostRuntime,
    workspace_id: &str,
    conversation_id: Option<&str>,
) -> String {
    conversation_id
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .or_else(|| {
            host.host().profiles().read(workspace_id).and_then(|p| {
                host.host()
                    .logical_main(&p)
                    .ok()
                    .or(p.agent_conversation_id)
            })
        })
        .unwrap_or_else(|| workspace_id.to_owned())
}

pub(crate) fn queued_meta_to_submit_attachment(
    meta: &peer_contract::worker_delivery::QueuedAttachmentMeta,
) -> Value {
    let mut obj = serde_json::Map::new();
    obj.insert("id".into(), Value::String(meta.id.clone()));
    obj.insert("name".into(), Value::String(meta.name.clone()));
    obj.insert("kind".into(), Value::String(meta.kind.clone()));
    obj.insert(
        "mimeType".into(),
        Value::String(meta.mime_type.clone().unwrap_or_default()),
    );
    if let Some(size) = meta.size_bytes {
        obj.insert("size".into(), Value::from(size));
        obj.insert("sizeBytes".into(), Value::from(size));
    }
    if let Some(data_url) = meta.data_url.as_ref().filter(|s| !s.trim().is_empty()) {
        obj.insert("dataUrl".into(), Value::String(data_url.clone()));
    } else if let Some(path) = meta.path.as_ref().filter(|s| !s.trim().is_empty()) {
        obj.insert("localPath".into(), Value::String(path.clone()));
    }
    Value::Object(obj)
}

pub(crate) fn hydrated_value_to_queued_meta(
    val: &Value,
) -> peer_contract::worker_delivery::QueuedAttachmentMeta {
    let id = val
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let name = val
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("attachment")
        .to_owned();
    let kind = match val.get("kind").and_then(Value::as_str) {
        Some("image") => "image".to_owned(),
        _ => "file".to_owned(),
    };
    let mime_type = val
        .get("mimeType")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let data_url = val
        .get("dataUrl")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned);
    let path = if data_url.is_some() {
        None
    } else {
        val.get("localPath")
            .or_else(|| val.get("path"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
    };
    let size_bytes = val
        .get("sizeBytes")
        .or_else(|| val.get("size"))
        .and_then(Value::as_u64);
    peer_contract::worker_delivery::QueuedAttachmentMeta {
        id,
        name,
        kind,
        mime_type,
        path,
        data_url,
        size_bytes,
    }
}

pub(crate) fn build_queue_delta(
    data_home: &std::path::Path,
    workspace_id: &str,
    target_kind: WorkerDeliveryTargetKind,
    target_id: &str,
) -> Option<QueueDeltaNotification> {
    let snap = peer_store::matter::v10::actor::send_record::read_current_queue(
        data_home, workspace_id.to_owned(), map_target_kind(target_kind), target_id.to_owned(),
    ).ok()?;
    let head = snap.head;
    let slot = snap.slot;
    let engine_kind = head
        .as_ref()
        .map_or(DeliveryEngineKind::Peer, |h| h.engine_kind);
    let supports_mid_turn_steer = head.as_ref().is_some_and(|h| h.supports_mid_turn_steer);
    let can_steer_live = slot.slot_phase == ExecutionSlotPhase::StreamingOrTools
        && slot
            .active_turn_id
            .as_deref()
            .is_some_and(|id| !id.trim().is_empty())
        && head.as_ref().is_some_and(|h| {
            h.active_turn_id == slot.active_turn_id
                && h.state == DeliveryHeadState::Running
                && h.supports_mid_turn_steer
                && !h.pending_approval
        });
    let items = snap
        .items
        .iter()
        .map(|r| {
            let mut item = row_to_queued_item(r, head.as_ref());
            item.can_steer_live &= can_steer_live;
            item
        })
        .collect();
    let state_revision = slot.state_revision.max(0) as u64;
    Some(QueueDeltaNotification {
        workspace_id: workspace_id.to_owned(),
        target_kind,
        target_id: target_id.to_owned(),
        engine_kind: unmap_engine_kind(engine_kind),
        supports_mid_turn_steer,
        can_steer_live,
        head_state: head
            .as_ref()
            .map_or_else(|| "idle".into(), |h| h.state.as_str().to_owned()),
        current_epoch: head.as_ref().map_or(0, |h| h.current_epoch.max(0) as u64),
        revision: next_delta_revision(slot.state_revision),
        items,
        slot_phase: Some(unmap_slot_phase(slot.slot_phase)),
        active_turn_id: slot.active_turn_id,
        has_visible_text: Some(slot.has_visible_text),
        drain_policy: Some(unmap_drain_policy(slot.drain_policy)),
        drain_pause_reason: slot.pause_reason,
        state_revision: Some(state_revision),
        background: Some(unmap_background_summary(snap.background)),
    })
}

pub(crate) fn emit_queue_delta(
    host: &ProjectHostRuntime,
    workspace_id: &str,
    target_kind: WorkerDeliveryTargetKind,
    target_id: &str,
) {
    if let Some(delta) = build_queue_delta(
        host.host().data_home(),
        workspace_id,
        target_kind,
        target_id,
    ) {
        // A broadcast has no per-connection registration or access revision.
        // Scoped readers must fetch the original from their own list call.
        #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
        let delta = queue_hint(delta);
        host.emit_worker_queue_delta(delta);
    }
}

#[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
pub(crate) fn queue_hint(delta: QueueDeltaNotification) -> QueueDeltaNotification {
    QueueDeltaNotification {
        workspace_id: delta.workspace_id,
        target_kind: delta.target_kind,
        target_id: delta.target_id,
        state_revision: delta.state_revision,
        ..Default::default()
    }
}

/// Update the single authoritative MainChat execution slot phase and broadcast
/// the versioned `worker.queue.delta` projection.
pub(crate) fn sync_main_chat_slot(
    host: &ProjectHostRuntime,
    workspace_id: &str,
    conversation_id: &str,
    phase: ExecutionSlotPhase,
    active_turn_id: Option<String>,
    has_visible_text: Option<bool>,
) {
    let Ok(actor) = actor_for(host.host().data_home()) else {
        return;
    };
    let (engine_kind, supports_mid_turn_steer) =
        resolve_workspace_engine(host, workspace_id, Some(conversation_id));
    let now_ms = chrono::Utc::now().timestamp_millis();
    if let Err(err) = actor.set_slot_phase(
        workspace_id.to_owned(),
        DeliveryTargetKind::MainChat,
        conversation_id.to_owned(),
        phase,
        active_turn_id,
        has_visible_text,
        None,
        None,
        Some(host.owner_epoch().to_owned()),
        engine_kind,
        supports_mid_turn_steer,
        now_ms,
    ) {
        stderr_line(format_args!("slot transition failed kind={:?}", err.kind));
        return;
    }
    emit_queue_delta(
        host,
        workspace_id,
        WorkerDeliveryTargetKind::MainChat,
        conversation_id,
    );
}

/// Edge-triggered visible text marker (`has_visible_text: false -> true`) so the
/// Desktop hides its single `正在处理…` indicator strictly when real text starts.
pub(crate) fn mark_main_chat_visible_text(
    host: &ProjectHostRuntime,
    workspace_id: &str,
    conversation_id: &str,
    turn_id: Option<String>,
) {
    let Ok(actor) = actor_for(host.host().data_home()) else {
        return;
    };
    let now_ms = chrono::Utc::now().timestamp_millis();
    if let Ok(Some(_)) = actor.mark_slot_visible_text(
        workspace_id.to_owned(),
        DeliveryTargetKind::MainChat,
        conversation_id.to_owned(),
        turn_id,
        now_ms,
    ) {
        emit_queue_delta(
            host,
            workspace_id,
            WorkerDeliveryTargetKind::MainChat,
            conversation_id,
        );
    }
}

/// Never resolve a missing logical ID to a different workspace target. The
/// in-memory check can veto cleanup, but only the writer may authorize it.
pub(crate) fn clear_aborted_preparing_slot(
    host: &ProjectHostRuntime,
    workspace_id: &str,
    conversation_id: Option<&str>,
) {
    let Some(logical) = conversation_id.filter(|id| !id.trim().is_empty()) else {
        return;
    };
    if host.has_live_foreground_slot_in_memory(workspace_id)
        || host
            .host()
            .runner()
            .activity_for(workspace_id)
            .is_some_and(|a| a.finished_at.is_none())
    {
        return;
    }
    let result = actor_for(host.host().data_home()).and_then(|actor| {
        let Some(request) = actor.observe_aborted_preparation(
            workspace_id,
            logical,
            host.host().host_id(),
            host.owner_epoch(),
        )?
        else {
            return Ok(false);
        };
        actor.clear_aborted_preparation(request)
    });
    match result {
        Ok(true) => emit_queue_delta(
            host,
            workspace_id,
            WorkerDeliveryTargetKind::MainChat,
            logical,
        ),
        Ok(false) => {}
        Err(err) => stderr_line(format_args!(
            "preparation cleanup failed kind={:?}",
            err.kind
        )),
    }
}

/// ADR 176 single atomic end-of-turn transition for MainChat (`FinalizeAndAdvance`).
/// MUST be invoked strictly AFTER `ActiveTurnGuard` and `workspace_lock` are dropped
/// in `run_single_tick` (or on `ResumeQueue` / startup reconciliation).
///
/// Guarantees:
/// - Never deadlocks against its own finishing turn guard (`INV-15`).
/// - Background child workers are orthogonal and never block MainChat draining (`INV-17`).
/// - Priority 1 (`SendNow`) > Priority 2 (User FIFO) > Priority 3 (Ready `ParentWake`).
/// - User stop with queued items transitions to `(Idle, PausedAfterStop)` (`INV-16`).
pub(crate) fn finalize_and_advance_main_chat(
    host: &Arc<ProjectHostRuntime>,
    workspace_id: &str,
    conversation_id: Option<&str>,
    disposition: FinalizeTurnDisposition,
) {
    let conv_id = resolve_main_chat_conversation_id(host, workspace_id, conversation_id);
    // Only skip if ANOTHER live in-memory foreground turn/parked slice already owns the slot.
    if host.has_live_foreground_slot_in_memory(workspace_id) {
        return;
    }
    let Ok(actor) = actor_for(host.host().data_home()) else {
        return;
    };
    let (engine_kind, supports_mid_turn_steer) =
        resolve_workspace_engine(host, workspace_id, Some(&conv_id));
    let now_ms = chrono::Utc::now().timestamp_millis();
    let claim_owner = format!("main_chat:{}", host.owner_epoch());

    // A legacy workspace key must never cause a second advance. Only the
    // registered logical target owns admission and the queue.
    let target_id = &conv_id;
    let Ok(outcome) = actor.finalize_and_advance(FinalizeAndAdvanceCmd {
        scope: workspace_id.to_owned(),
        target_kind: DeliveryTargetKind::MainChat,
        target_id: target_id.clone(),
        engine_kind,
        supports_mid_turn_steer,
        owner_epoch: host.owner_epoch().to_owned(),
        claim_owner,
        claim_ttl_ms: 120_000,
        now_ms,
        max_batch: 1,
        disposition,
    }) else {
        return;
    };
    publish_main_chat_advance(host, workspace_id, target_id, outcome);
}

/// Dispatch only what the writer actually committed, outside its loan.
pub(crate) fn publish_main_chat_advance(
    host: &Arc<ProjectHostRuntime>,
    workspace_id: &str,
    target_id: &str,
    outcome: FinalizeAndAdvanceOutcome,
) {
    emit_queue_delta(
        host,
        workspace_id,
        WorkerDeliveryTargetKind::MainChat,
        target_id,
    );
    match outcome {
        FinalizeAndAdvanceOutcome::ClaimedNextUser { claimed, .. } => {
            if let Some(first) = claimed.into_iter().next() {
                host.prepare_claimed_input(first);
            }
        }
        FinalizeAndAdvanceOutcome::ReadyParentWake { .. } => {
            host.notify_due_work_and_wake(workspace_id);
        }
        FinalizeAndAdvanceOutcome::Idle { .. } => {}
    }
}

impl ProjectHostRuntime {
    fn prepare_claimed_input_inner(
        self: &Arc<Self>,
        first: &peer_store::matter::v11::WorkerDeliveryRow,
    ) -> Result<(), &'static str> {
        let (quote_refs, attachments) = if let Some(original) =
            peer_contract::worker_delivery::MainChatOriginal::decode(&first.attachments_json)
        {
            let items = self
                .host()
                .prepare_desktop_original(&first.scope, &first.target_id, &original)
                .map_err(|e| e.code)?;
            (original.quote_refs, items)
        } else {
            let metas: Vec<peer_contract::worker_delivery::QueuedAttachmentMeta> =
                serde_json::from_str(&first.attachments_json)
                    .map_err(|_| "INVALID_QUEUED_ATTACHMENTS")?;
            (
                Vec::new(),
                metas.iter().map(queued_meta_to_submit_attachment).collect(),
            )
        };
        let req = SubmitInputRequest {
            workspace_id: &first.scope,
            input_id: &first.delivery_id,
            surface: "desktop",
            text: &first.body_text,
            anchor_refs: Vec::new(),
            quote_refs,
            task_refs: Vec::new(),
            attachment_refs: Vec::new(),
            attachments,
            answer_to: None,
            history_ref: None,
            history_snapshot_id: None,
            history_confirmed: None,
        };
        self.host()
            .submit_claimed_input(&req, first)
            .map_err(|e| e.code)?;
        Ok(())
    }

    pub(crate) fn finish_claimed_input(
        self: &Arc<Self>,
        first: peer_store::matter::v11::WorkerDeliveryRow,
    ) {
        let owner = format!("main_chat:{}", self.owner_epoch());
        if first.claim_owner.as_deref() != Some(&owner) || !self.host().holds_lease(&first.scope) {
            return;
        }
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.prepare_claimed_input_inner(&first)
        }))
        .unwrap_or(Err("runtime_probe_failed"));
        let ws = &first.scope;
        if let Err(reason) = result {
            if !self.host().holds_lease(ws) {
                return;
            }
            let actor = match actor_for(self.host().data_home()) {
                Ok(actor) => actor,
                Err(err) => {
                    stderr_line(format_args!(
                        "delivery rollback unavailable kind={:?}",
                        err.kind
                    ));
                    return;
                }
            };
            // A lost commit reply may already have an admitted attempt. Never
            // refresh the identity and retry a rejected rollback or publish it.
            if let Err(err) = actor.with_kernel(true, |k| {
                k.reject_delivery_claim(&first, reason, chrono::Utc::now().timestamp_millis())
            }) {
                use peer_store::matter::v10::Error;
                let kind = match err {
                    Error::Fenced => "fenced",
                    Error::Conflict => "conflict",
                    _ if err.is_busy() => "busy",
                    _ => "store",
                };
                stderr_line(format_args!("delivery rollback rejected kind={kind}"));
                return;
            }
        } else {
            self.commit_pending_foreground_timeline(ws);
            self.emit_conversation_changed(ws, Some(&first.target_id));
            self.emit_changed(vec![ws.clone()]);
        }
        emit_queue_delta(
            self,
            ws,
            WorkerDeliveryTargetKind::MainChat,
            &first.target_id,
        );
        if result.is_ok() {
            self.wake_workspace_for_user_input(ws);
        }
    }
}

/// Run once per owned workspace on daemon startup (`ensure_workspace_ready`):
/// heals stale `owner_epoch` / pre-r46 zombie `running` heads and immediately
/// advances any `(Idle, Auto, Queue > 0)` MainChat queue without polling timers.
pub(crate) fn reconcile_workspace_startup_slots(
    host: &Arc<ProjectHostRuntime>,
    workspace_id: &str,
) -> peer_store::matter::v10::Result<()> {
    use peer_store::matter::v10::{Error, Fence};
    let service = host.host();
    let bot = service
        .profiles()
        .read(workspace_id)
        .filter(|p| p.is_active())
        .and_then(|p| p.registration_id)
        .ok_or(Error::Fenced)?;
    let actor = actor_for(service.data_home()).map_err(|_| Error::Unknown)?;
    let logical = actor
        .read_logical_for_bot(workspace_id, &bot)
        .map_err(|_| Error::Unknown)?
        .ok_or(Error::Fenced)?;
    let writer = actor
        .with_kernel(false, |k| k.workspace_writer_state(workspace_id))?
        .ok_or(Error::Fenced)?;
    if writer.owner != service.host_id() || !service.holds_lease(workspace_id) {
        return Err(Error::Fenced);
    }
    let result = actor.with_kernel(true, |k| {
        k.recover_main_chat_startup(
            Fence {
                workspace: workspace_id,
                owner: service.host_id(),
                generation: writer.generation,
                now: chrono::Utc::now().timestamp_millis(),
            },
            &bot,
            &logical,
            host.owner_epoch(),
        )
    })?;
    if let Some(outcome) = result {
        publish_main_chat_advance(host, workspace_id, &logical, outcome);
    } else {
        emit_queue_delta(
            host,
            workspace_id,
            WorkerDeliveryTargetKind::MainChat,
            &logical,
        );
    }
    Ok(())
}

pub(crate) fn handle_send(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let req: WorkerSendRequest = serde_json::from_value(params)
        .map_err(|e| RpcError::invalid_params(format!("invalid worker.delivery.send: {e}")))?;

    if req.operation_id.trim().is_empty() || req.interrupt_current == Some(true) {
        return Err(RpcError::invalid_params("UPGRADE_REQUIRED"));
    }
    // MainChat shares the exact same single-writer admission gate as
    // `project.bot.submitInput`: when busy OR existing queue > 0 (e.g.
    // PausedAfterStop), atomically enqueue into `worker_deliveries` without
    // touching `timeline_outbox`. Only when genuinely Idle + empty queue do we
    // start immediately!
    if req.target_kind == WorkerDeliveryTargetKind::MainChat {
        let target_conv_id = resolve_main_chat_conversation_id(
            &ctx.project_host,
            &req.workspace_id,
            Some(&req.target_id),
        );
        let hint_active = ctx
            .project_host
            .is_main_chat_turn_active(&req.workspace_id, Some(&target_conv_id));
        let (engine_kind, supports_mid_turn_steer) =
            resolve_workspace_engine(&ctx.project_host, &req.workspace_id, Some(&target_conv_id));
        let now_ms = chrono::Utc::now().timestamp_millis();
        peer_project_agent::supervisor::delivery::validate_delivery_security(
            ctx.project_host.host().data_home(),
            &req.workspace_id,
            &req.text,
            &req.attachments,
        )
        .map_err(|e| RpcError::invalid_params(e.code.to_string()))?;
        let attachments_json = serde_json::to_string(&req.attachments)
            .map_err(|_| RpcError::invalid_params("invalid attachments".to_owned()))?;
        let actor = actor_for(ctx.project_host.host().data_home())
            .map_err(|_| RpcError::internal_error("MATTER_STORE_UNAVAILABLE".to_owned()))?;
        let intent = match req.intent {
            Some(peer_contract::worker_delivery::WorkerDeliveryIntent::Steer) => {
                DeliveryIntent::Steer
            }
            Some(peer_contract::worker_delivery::WorkerDeliveryIntent::Amend) => {
                DeliveryIntent::Amend
            }
            Some(peer_contract::worker_delivery::WorkerDeliveryIntent::Supplement) => {
                DeliveryIntent::Supplement
            }
            _ => DeliveryIntent::Followup,
        };
        let (outcome, measure) = actor
            .admit_main_chat_measured(
                EnqueueDeliveryCmd {
                    delivery_id: req.operation_id.clone(),
                    scope: req.workspace_id.clone(),
                    target_kind: DeliveryTargetKind::MainChat,
                    target_id: req.target_id.clone(),
                    matter_id: None,
                    run_id: None,
                    session_id: Some(target_conv_id.clone()),
                    sender_kind: DeliverySenderKind::User,
                    sender_ref: "owner:desktop".to_owned(),
                    intent,
                    body_text: req.text.clone(),
                    attachments_json,
                    engine_kind,
                    supports_mid_turn_steer,
                    ack_unknown_risk: req.ack_unknown_risk.unwrap_or(false),
                    interrupt_requested: req.interrupt_current.unwrap_or(false),
                    write_mode: false,
                    claim_owner: format!("main_chat:{}", ctx.project_host.owner_epoch()),
                    claim_ttl_ms: 120_000,
                    now_ms,
                },
                hint_active,
            )
            .map_err(|_| RpcError::internal_error("DELIVERY_STORE_ERROR".to_owned()))?;
        let mut prepare = None;
        let queued_count = || measure.map(|m| m.queued)
            .ok_or_else(|| RpcError::internal_error("DELIVERY_UNCONFIRMED".to_owned()));
        let resp = match outcome {
            EnqueueDeliveryOutcome::Deduped { .. } | EnqueueDeliveryOutcome::SteerLiveTicket { .. } => {
                return Err(RpcError::internal_error("DELIVERY_UNCONFIRMED".to_owned()));
            }
            EnqueueDeliveryOutcome::QueuedForNextTurn { row, head, reason } => WorkerSendResponse {
                ok: true,
                delivery_id: row.delivery_id,
                target_kind: req.target_kind,
                target_id: req.target_id.clone(),
                outcome: WorkerDeliveryOutcomeKind::QueuedForNextTurn,
                target_epoch: head.current_epoch.max(0) as u64,
                queue_seq: Some(row.seq.max(0) as u64),
                reason: Some(reason),
                queued_count: queued_count()?,
                ..Default::default()
            },
            EnqueueDeliveryOutcome::QueuedTurnBoundary { row, head } => WorkerSendResponse {
                ok: true,
                delivery_id: row.delivery_id,
                target_kind: req.target_kind,
                target_id: req.target_id.clone(),
                outcome: WorkerDeliveryOutcomeKind::QueuedTurnBoundary,
                target_epoch: head.current_epoch.max(0) as u64,
                queue_seq: Some(row.seq.max(0) as u64),
                queued_count: queued_count()?,
                ..Default::default()
            },
            EnqueueDeliveryOutcome::EffectUnknownRequiresAck => WorkerSendResponse {
                ok: false,
                delivery_id: req.operation_id.clone(),
                target_kind: req.target_kind,
                target_id: req.target_id.clone(),
                outcome: WorkerDeliveryOutcomeKind::EffectUnknownRequiresAck,
                error_code: Some("EFFECT_UNKNOWN_REQUIRES_ACK".into()),
                ..Default::default()
            },
            EnqueueDeliveryOutcome::OperationConflict => WorkerSendResponse {
                ok: false,
                delivery_id: req.operation_id.clone(),
                target_kind: req.target_kind,
                target_id: req.target_id.clone(),
                outcome: WorkerDeliveryOutcomeKind::OperationConflict,
                error_code: Some("OPERATION_CONFLICT".into()),
                ..Default::default()
            },
            EnqueueDeliveryOutcome::ResumedInPlaceClaimed { row, new_epoch, .. } => {
                prepare = Some(row);
                WorkerSendResponse {
                    ok: true,
                    delivery_id: req.operation_id.clone(),
                    target_kind: req.target_kind,
                    target_id: req.target_id.clone(),
                    outcome: WorkerDeliveryOutcomeKind::ResumedInPlace,
                    target_epoch: new_epoch.max(0) as u64,
                    queued_count: queued_count()?,
                    ..Default::default()
                }
            }
            EnqueueDeliveryOutcome::SessionSuperseded { .. } => {
                return Err(RpcError::invalid_params("SESSION_SUPERSEDED".to_owned()));
            }
        };
        emit_queue_delta(
            &ctx.project_host,
            &req.workspace_id,
            WorkerDeliveryTargetKind::MainChat,
            &req.target_id,
        );
        if let Some(row) = prepare {
            ctx.project_host.prepare_claimed_input(row);
        }
        return serde_json::to_value(resp).map_err(|e| RpcError::internal_error(e.to_string()));
    }

    let supervisor = ctx.project_host.host().supervisor();
    let resp: WorkerSendResponse = match supervisor.deliver_worker_message(
        &req,
        DeliverySenderKind::User,
        "owner:desktop",
        false,
    ) {
        Ok(r) => r,
        Err(err) => WorkerSendResponse {
            ok: false,
            delivery_id: req.operation_id.clone(),
            target_kind: req.target_kind,
            target_id: req.target_id.clone(),
            outcome: WorkerDeliveryOutcomeKind::OperationConflict,
            error_code: Some(err.code.to_owned()),
            error_message: Some(err.detail),
            ..Default::default()
        },
    };

    if resp.ok {
        if !resp.deduped
            && let (
                WorkerDeliveryTargetKind::MatterRun | WorkerDeliveryTargetKind::StandaloneWorker,
                WorkerDeliveryOutcomeKind::ResumedInPlace
                | WorkerDeliveryOutcomeKind::ContinuedWithContextHandoff,
            ) = (req.target_kind, resp.outcome)
        {
            ctx.project_host
                .promote_and_spawn_queued_workers(&req.workspace_id);
            ctx.project_host
                .emit_changed(vec![req.workspace_id.clone()]);
        }
        emit_queue_delta(
            &ctx.project_host,
            &req.workspace_id,
            req.target_kind,
            &resp.target_id,
        );
    }

    serde_json::to_value(resp).map_err(|e| RpcError::internal_error(e.to_string()))
}

pub(crate) fn handle_effort(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let req: peer_contract::worker_delivery::SetWorkerEffortRequest =
        serde_json::from_value(params)
            .map_err(|_| RpcError::invalid_params("invalid_worker_effort"))?;
    if !peer_project_agent::is_valid_workspace_id(&req.workspace_id) {
        return Err(RpcError::invalid_params("invalid_worker_target"));
    }
    let host = &ctx.project_host;
    let view = host
        .host()
        .supervisor()
        .set_worker_effort(&req, |ws| host.desktop_input_writer(ws))
        .map_err(|e| RpcError::invalid_params(e.code))?;
    ctx.project_host.emit_changed(vec![req.workspace_id]);
    serde_json::to_value(view).map_err(|e| RpcError::internal_error(e.to_string()))
}

pub(crate) fn handle_list(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let req: QueueListRequest = serde_json::from_value(params)
        .map_err(|e| RpcError::invalid_params(format!("invalid worker.queue.list: {e}")))?;
    // The list uses its own existing RPC admission and current workspace,
    // never the historical receipt's offer, target, count or registration.
    let host = ctx.project_host.host();
    let current = || {
        if peer_store::ReadDeadline::expired() {
            return None;
        }
        let (profile, revision) = host.profiles().read_strict_with_revision(&req.workspace_id).ok()??;
        if !profile.is_active() || profile.workspace_id != req.workspace_id {
            return None;
        }
        let registration = profile.registration_id.filter(|id| !id.trim().is_empty())?;
        Some((registration, revision))
    };
    let unavailable = || RpcError::internal_error("QUEUE_UNAVAILABLE");
    let before = current().ok_or_else(unavailable)?;
    let scoped = ctx.input_negotiated();
    #[cfg(feature = "local-acceptance")]
    if !scoped {
        return Err(unavailable());
    }
    let resp: QueueListResponse = host.supervisor()
        .list_worker_queue(&req, scoped.then_some(before.0.as_str()))
        .map_err(|_| unavailable())?;
    if current().as_ref() != Some(&before) || peer_store::ReadDeadline::expired() {
        return Err(unavailable());
    }
    serde_json::to_value(resp).map_err(|e| RpcError::internal_error(e.to_string()))
}

pub(crate) fn handle_action(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let req: QueueActionRequest = serde_json::from_value(params)
        .map_err(|e| RpcError::invalid_params(format!("invalid worker.queue.action: {e}")))?;
    let supervisor = ctx.project_host.host().supervisor();
    let resp: QueueActionResponse =
        match supervisor.execute_worker_queue_action(&req, "owner:desktop") {
            Ok(r) => r,
            Err(err) => QueueActionResponse {
                ok: false,
                status: "error".into(),
                error_code: Some(err.code.to_owned()),
                error_message: Some(err.detail),
                ..Default::default()
            },
        };
    if resp.ok {
        match req.action {
            WorkerQueueActionKind::ResumeQueue => {
                if req.target_kind == WorkerDeliveryTargetKind::MainChat {
                    if !ctx
                        .project_host
                        .is_main_chat_turn_active(&req.workspace_id, Some(&req.target_id))
                    {
                        finalize_and_advance_main_chat(
                            &ctx.project_host,
                            &req.workspace_id,
                            Some(&req.target_id),
                            FinalizeTurnDisposition::Completed,
                        );
                    }
                } else {
                    ctx.project_host
                        .promote_and_spawn_queued_workers(&req.workspace_id);
                }
            }
            WorkerQueueActionKind::SendNow | WorkerQueueActionKind::SendAll => {
                if req.interrupt_current == Some(true) {
                    if req.target_kind == WorkerDeliveryTargetKind::MainChat {
                        // Explicit steer-interrupt keeps `Auto` drain policy so the
                        // promoted message claims & runs immediately after stop unwinds.
                        ctx.project_host
                            .stop_active_workspace_turn(&req.workspace_id);
                    } else if let Some(plan) =
                        supervisor.find_plan_by_session(&req.workspace_id, &req.target_id)
                        && let Some(sid) = plan["delegationOrigin"]["sessionId"].as_str()
                    {
                        ctx.project_host
                            .cancel_live_worker(sid, "user_interrupt_followup");
                    }
                } else if req.target_kind == WorkerDeliveryTargetKind::MainChat
                    && !ctx
                        .project_host
                        .is_main_chat_turn_active(&req.workspace_id, Some(&req.target_id))
                {
                    // Promotion only changes rank. A pause must be cleared
                    // through an explicit ResumeQueue command.
                    finalize_and_advance_main_chat(
                        &ctx.project_host,
                        &req.workspace_id,
                        Some(&req.target_id),
                        FinalizeTurnDisposition::Completed,
                    );
                }
            }
            _ => {}
        }
    }
    emit_queue_delta(
        &ctx.project_host,
        &req.workspace_id,
        req.target_kind,
        &req.target_id,
    );
    serde_json::to_value(resp).map_err(|e| RpcError::internal_error(e.to_string()))
}

pub(crate) fn emit_worker_send_delta_from_control(
    ctx: &ServerContext,
    workspace_id: &str,
    run_id: &str,
    is_matter_run: bool,
) {
    emit_queue_delta(
        &ctx.project_host,
        workspace_id,
        if is_matter_run {
            WorkerDeliveryTargetKind::MatterRun
        } else {
            WorkerDeliveryTargetKind::StandaloneWorker
        },
        run_id,
    );
}

#[allow(dead_code)]
fn _unused_json_marker() -> Value {
    json!({})
}

#[cfg(test)]
mod u13_projection {
    use super::*;
    use crate::{CoreEngine, CoreServerConfig};
    use peer_contract::worker_delivery::WorkerDeliveryIntent;
    use peer_protocol::runtime_harness::{RuntimeBinding, RuntimeKind};
    use peer_runtime::CancellationToken;
    use peer_store::matter::v11::QueueDrainPolicy;

    #[tokio::test]
    async fn list_delta_and_items_require_a_matching_live_turn() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let engine = CoreEngine::new(
            CoreServerConfig::new("0.1.0-u13", home.path().to_owned()),
            CancellationToken::new(),
            None,
        )
        .unwrap();
        let host = engine.project_host.host();
        let (entry, profile) = host.bind_workspace(workspace.path(), Some("U13")).unwrap();
        let ws = entry.workspace_id;
        let target = host.logical_main(&profile).unwrap();
        host.ensure_lease(&ws).unwrap();
        host.profiles()
            .set_runtime_binding(
                &ws,
                Some(RuntimeBinding {
                    kind: RuntimeKind::Codex,
                    ..Default::default()
                }),
            )
            .unwrap();
        let ctx = engine.context_for_client(1);
        let actor = actor_for(home.path()).unwrap();
        let kind = WorkerDeliveryTargetKind::MainChat;
        let phase = |phase, turn: Option<&str>| {
            actor
                .set_slot_phase(
                    ws.clone(),
                    DeliveryTargetKind::MainChat,
                    target.clone(),
                    phase,
                    turn.map(str::to_owned),
                    Some(false),
                    Some(QueueDrainPolicy::Auto),
                    None,
                    Some(engine.project_host.owner_epoch().to_owned()),
                    DeliveryEngineKind::Codex,
                    true,
                    chrono::Utc::now().timestamp_millis(),
                )
                .unwrap();
        };
        phase(ExecutionSlotPhase::Preparing, None);
        let response: WorkerSendResponse = serde_json::from_value(
            handle_send(
                &ctx,
                serde_json::to_value(WorkerSendRequest {
                    workspace_id: ws.clone(),
                    target_kind: kind,
                    target_id: target.clone(),
                    operation_id: "q0".into(),
                    text: "first".into(),
                    intent: Some(WorkerDeliveryIntent::Followup),
                    ..Default::default()
                })
                .unwrap(),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(response.ok);
        assert_eq!(response.queued_count, 1);
        let check = |expected: bool| {
            let list: QueueListResponse = serde_json::from_value(
                handle_list(
                    &ctx,
                    serde_json::to_value(QueueListRequest {
                        workspace_id: ws.clone(),
                        target_kind: kind,
                        target_id: target.clone(),
                    })
                    .unwrap(),
                )
                .unwrap(),
            )
            .unwrap();
            let delta = build_queue_delta(home.path(), &ws, kind, &target).unwrap();
            assert_eq!(list.state_revision, delta.state_revision);
            assert!(list.supports_mid_turn_steer && delta.supports_mid_turn_steer);
            assert_eq!(list.can_steer_live, expected);
            assert_eq!(delta.can_steer_live, expected);
            assert_eq!(list.items, delta.items);
            assert_eq!(list.items.len(), 1);
            assert_eq!(list.items[0].queue_id, "q0");
            assert_eq!(list.items[0].can_steer_live, expected);
        };
        check(false);
        phase(ExecutionSlotPhase::StreamingOrTools, Some("turn"));
        check(true);
        phase(ExecutionSlotPhase::AwaitingApproval, Some("turn"));
        check(false);
        phase(ExecutionSlotPhase::Stopping, Some("turn"));
        check(false);
        engine.shutdown_and_drain().await;
    }
}

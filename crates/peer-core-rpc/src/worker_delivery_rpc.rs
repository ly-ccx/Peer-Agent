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
use peer_store::matter::v10::actor_for;
use peer_store::matter::v11::{
    DeliveryEngineKind, DeliveryHeadState, DeliveryIntent, DeliveryMode, DeliverySenderKind,
    DeliveryTargetKind, EnqueueDeliveryCmd, EnqueueDeliveryOutcome, ExecutionSlotPhase,
    FinalizeAndAdvanceCmd, FinalizeAndAdvanceOutcome, FinalizeTurnDisposition, QueueDrainPolicy,
    SyncHeadCmd,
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
    let actor = actor_for(data_home).ok()?;
    let store_kind = map_target_kind(target_kind);
    let snap = actor
        .read_projected_slot_snapshot(workspace_id, store_kind, target_id)
        .ok()?;
    let head = snap.head;
    let slot = snap.slot;
    let items = snap
        .items
        .iter()
        .map(|r| row_to_queued_item(r, head.as_ref()))
        .collect();
    let engine_kind = head
        .as_ref()
        .map_or(DeliveryEngineKind::Peer, |h| h.engine_kind);
    let supports_mid_turn_steer = head.as_ref().is_some_and(|h| h.supports_mid_turn_steer);
    let can_steer_live = head.as_ref().is_some_and(|h| {
        h.state == DeliveryHeadState::Running && h.supports_mid_turn_steer && !h.pending_approval
    });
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
        host.emit_worker_queue_delta(delta);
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
    let _ = actor.set_slot_phase(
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
    );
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

/// Reset a speculatively set `Preparing` slot back to `Idle` if `run_single_tick_locked`
/// returned early before starting a foreground turn (e.g. lease unavailable).
pub(crate) fn clear_aborted_preparing_slot(
    host: &ProjectHostRuntime,
    workspace_id: &str,
    conversation_id: Option<&str>,
) {
    let conv_id = resolve_main_chat_conversation_id(host, workspace_id, conversation_id);
    if host.is_main_chat_turn_active(workspace_id, Some(&conv_id)) {
        return;
    }
    let Ok(actor) = actor_for(host.host().data_home()) else {
        return;
    };
    let Ok(snap) =
        actor.read_projected_slot_snapshot(workspace_id, DeliveryTargetKind::MainChat, &conv_id)
    else {
        return;
    };
    if snap.slot.slot_phase == ExecutionSlotPhase::Preparing {
        sync_main_chat_slot(
            host,
            workspace_id,
            &conv_id,
            ExecutionSlotPhase::Idle,
            None,
            Some(false),
        );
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

    let mut candidate_targets = vec![conv_id.clone()];
    if conv_id != workspace_id {
        candidate_targets.push(workspace_id.to_owned());
    }

    for (idx, target_id) in candidate_targets.iter().enumerate() {
        // Only run secondary workspace-keyed target if it actually has rows or a head.
        if idx > 0 {
            let has_legacy = actor
                .read_projected_slot_snapshot(workspace_id, DeliveryTargetKind::MainChat, target_id)
                .is_ok_and(|s| !s.items.is_empty() || s.head.is_some());
            if !has_legacy {
                continue;
            }
        }
        let Ok(outcome) = actor.finalize_and_advance(FinalizeAndAdvanceCmd {
            scope: workspace_id.to_owned(),
            target_kind: DeliveryTargetKind::MainChat,
            target_id: target_id.clone(),
            engine_kind,
            supports_mid_turn_steer,
            owner_epoch: host.owner_epoch().to_owned(),
            claim_owner: claim_owner.clone(),
            claim_ttl_ms: 120_000,
            now_ms,
            max_batch: 1,
            disposition: disposition.clone(),
        }) else {
            continue;
        };
        match outcome {
            FinalizeAndAdvanceOutcome::ClaimedNextUser { claimed, .. } => {
                if let Some(first) = claimed.first() {
                    let parsed_metas: Vec<peer_contract::worker_delivery::QueuedAttachmentMeta> =
                        serde_json::from_str(&first.attachments_json).unwrap_or_default();
                    let attachments: Vec<Value> = parsed_metas
                        .iter()
                        .map(queued_meta_to_submit_attachment)
                        .collect();
                    let req = SubmitInputRequest {
                        workspace_id,
                        input_id: &first.delivery_id,
                        surface: "desktop",
                        text: &first.body_text,
                        anchor_refs: Vec::new(),
                        quote_refs: Vec::new(),
                        task_refs: Vec::new(),
                        attachment_refs: Vec::new(),
                        attachments,
                        answer_to: None,
                        history_ref: None,
                        history_snapshot_id: None,
                        history_confirmed: None,
                    };
                    if host
                        .host()
                        .submit_conversation_input(&req, Some(&conv_id), None)
                        .is_ok()
                    {
                        let _ = actor.mark_deliveries_delivered(
                            vec![first.delivery_id.clone()],
                            DeliveryMode::QueuedForNextTurn,
                            None,
                            now_ms,
                        );
                        host.commit_pending_foreground_timeline(workspace_id);
                        host.emit_conversation_changed(workspace_id, Some(&conv_id));
                        host.emit_changed(vec![workspace_id.to_owned()]);
                        emit_queue_delta(
                            host,
                            workspace_id,
                            WorkerDeliveryTargetKind::MainChat,
                            target_id,
                        );
                        host.wake_workspace_for_user_input(workspace_id);
                        return;
                    } else {
                        // Roll back claimed item to queued and pause on submission failure.
                        let _ = actor.fallback_steer_to_resume(first.delivery_id.clone(), now_ms);
                        let _ = actor.set_slot_phase(
                            workspace_id.to_owned(),
                            DeliveryTargetKind::MainChat,
                            target_id.clone(),
                            ExecutionSlotPhase::Idle,
                            None,
                            Some(false),
                            Some(QueueDrainPolicy::PausedAfterFailure),
                            Some(Some("submit_claimed_failed".to_owned())),
                            Some(host.owner_epoch().to_owned()),
                            engine_kind,
                            supports_mid_turn_steer,
                            now_ms,
                        );
                    }
                }
                emit_queue_delta(
                    host,
                    workspace_id,
                    WorkerDeliveryTargetKind::MainChat,
                    target_id,
                );
                return;
            }
            FinalizeAndAdvanceOutcome::ReadyParentWake { .. } => {
                emit_queue_delta(
                    host,
                    workspace_id,
                    WorkerDeliveryTargetKind::MainChat,
                    target_id,
                );
                // Priority 3: only reached when user queue is empty & policy is Auto.
                host.notify_due_work_and_wake(workspace_id);
                return;
            }
            FinalizeAndAdvanceOutcome::Idle { .. } => {
                emit_queue_delta(
                    host,
                    workspace_id,
                    WorkerDeliveryTargetKind::MainChat,
                    target_id,
                );
            }
        }
    }
}

/// Run once per owned workspace on daemon startup (`ensure_workspace_ready`):
/// heals stale `owner_epoch` / pre-r46 zombie `running` heads and immediately
/// advances any `(Idle, Auto, Queue > 0)` MainChat queue without polling timers.
pub(crate) fn reconcile_workspace_startup_slots(
    host: &Arc<ProjectHostRuntime>,
    workspace_id: &str,
) {
    let Ok(actor) = actor_for(host.host().data_home()) else {
        return;
    };
    let now_ms = chrono::Utc::now().timestamp_millis();
    let Ok(targets) = actor.reconcile_startup_slots(
        Some(workspace_id.to_owned()),
        host.owner_epoch().to_owned(),
        now_ms,
    ) else {
        return;
    };
    if targets.is_empty() {
        let conv_id = resolve_main_chat_conversation_id(host, workspace_id, None);
        emit_queue_delta(
            host,
            workspace_id,
            WorkerDeliveryTargetKind::MainChat,
            &conv_id,
        );
        return;
    }
    for target in targets {
        finalize_and_advance_main_chat(
            host,
            &target.scope,
            Some(&target.target_id),
            FinalizeTurnDisposition::Completed,
        );
    }
}

/// Keep legacy signature for any existing internal callers (forwards to atomic
/// `sync_main_chat_slot`).
#[allow(dead_code)]
pub(crate) fn sync_main_chat_head(
    host: &ProjectHostRuntime,
    workspace_id: &str,
    conversation_id: &str,
    state: DeliveryHeadState,
    active_turn_id: Option<String>,
) {
    let phase = ExecutionSlotPhase::from_head_state(state);
    sync_main_chat_slot(
        host,
        workspace_id,
        conversation_id,
        phase,
        active_turn_id,
        None,
    );
}

pub(crate) fn handle_send(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let req: WorkerSendRequest = serde_json::from_value(params)
        .map_err(|e| RpcError::invalid_params(format!("invalid worker.delivery.send: {e}")))?;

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
        let attachments_json =
            serde_json::to_string(&req.attachments).unwrap_or_else(|_| "[]".to_owned());
        if let Ok(actor) = actor_for(ctx.project_host.host().data_home()) {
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
            if let Ok(Some(outcome)) = actor.enqueue_main_chat_if_active(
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
                Some(target_conv_id.clone()),
                hint_active,
            ) {
                let queued_count = actor
                    .list_queued_deliveries(
                        &req.workspace_id,
                        DeliveryTargetKind::MainChat,
                        &req.target_id,
                    )
                    .map(|(_, rows)| rows.len() as u32)
                    .unwrap_or(0);
                let resp = match outcome {
                    EnqueueDeliveryOutcome::Deduped { row, head } => WorkerSendResponse {
                        ok: true,
                        delivery_id: row.delivery_id,
                        target_kind: req.target_kind,
                        target_id: req.target_id.clone(),
                        outcome: WorkerDeliveryOutcomeKind::Deduped,
                        target_epoch: head.current_epoch.max(0) as u64,
                        queue_seq: Some(row.seq.max(0) as u64),
                        deduped: true,
                        queued_count,
                        ..Default::default()
                    },
                    EnqueueDeliveryOutcome::QueuedForNextTurn { row, head, reason } => {
                        WorkerSendResponse {
                            ok: true,
                            delivery_id: row.delivery_id,
                            target_kind: req.target_kind,
                            target_id: req.target_id.clone(),
                            outcome: WorkerDeliveryOutcomeKind::QueuedForNextTurn,
                            target_epoch: head.current_epoch.max(0) as u64,
                            queue_seq: Some(row.seq.max(0) as u64),
                            reason: Some(reason),
                            queued_count,
                            ..Default::default()
                        }
                    }
                    EnqueueDeliveryOutcome::QueuedTurnBoundary { row, head } => {
                        WorkerSendResponse {
                            ok: true,
                            delivery_id: row.delivery_id,
                            target_kind: req.target_kind,
                            target_id: req.target_id.clone(),
                            outcome: WorkerDeliveryOutcomeKind::QueuedTurnBoundary,
                            target_epoch: head.current_epoch.max(0) as u64,
                            queue_seq: Some(row.seq.max(0) as u64),
                            queued_count,
                            ..Default::default()
                        }
                    }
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
                    _ => WorkerSendResponse {
                        ok: true,
                        delivery_id: req.operation_id.clone(),
                        target_kind: req.target_kind,
                        target_id: req.target_id.clone(),
                        outcome: WorkerDeliveryOutcomeKind::QueuedForNextTurn,
                        queued_count,
                        ..Default::default()
                    },
                };
                emit_queue_delta(
                    &ctx.project_host,
                    &req.workspace_id,
                    WorkerDeliveryTargetKind::MainChat,
                    &req.target_id,
                );
                return serde_json::to_value(resp)
                    .map_err(|e| RpcError::internal_error(e.to_string()));
            }
            // Genuinely Idle + empty queue: ensure head is idle before delegating to
            // supervisor `deliver_worker_message` (which claims ResumedInPlace).
            let _ = actor.sync_delivery_head(SyncHeadCmd {
                scope: req.workspace_id.clone(),
                target_kind: DeliveryTargetKind::MainChat,
                target_id: req.target_id.clone(),
                matter_id: None,
                run_id: None,
                session_id: Some(target_conv_id),
                state: DeliveryHeadState::Idle,
                engine_kind,
                supports_mid_turn_steer,
                active_turn_id: None,
                pending_approval: false,
                superseded_by_run_id: None,
                now_ms,
            });
        }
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
        match (req.target_kind, resp.outcome) {
            (
                WorkerDeliveryTargetKind::MatterRun | WorkerDeliveryTargetKind::StandaloneWorker,
                WorkerDeliveryOutcomeKind::ResumedInPlace
                | WorkerDeliveryOutcomeKind::ContinuedWithContextHandoff,
            ) => {
                ctx.project_host
                    .promote_and_spawn_queued_workers(&req.workspace_id);
                ctx.project_host
                    .emit_changed(vec![req.workspace_id.clone()]);
            }
            (
                WorkerDeliveryTargetKind::MainChat,
                WorkerDeliveryOutcomeKind::ResumedInPlace
                | WorkerDeliveryOutcomeKind::ContinuedWithContextHandoff,
            ) => {
                let attachments: Vec<Value> = req
                    .attachments
                    .iter()
                    .map(queued_meta_to_submit_attachment)
                    .collect();
                let submit = SubmitInputRequest {
                    workspace_id: &req.workspace_id,
                    input_id: &req.operation_id,
                    surface: "desktop",
                    text: &req.text,
                    anchor_refs: Vec::new(),
                    quote_refs: Vec::new(),
                    task_refs: Vec::new(),
                    attachment_refs: Vec::new(),
                    attachments,
                    answer_to: None,
                    history_ref: None,
                    history_snapshot_id: None,
                    history_confirmed: None,
                };
                if ctx
                    .project_host
                    .host()
                    .submit_conversation_input(&submit, Some(&req.target_id), None)
                    .is_ok()
                {
                    if let Ok(actor) = actor_for(ctx.project_host.host().data_home()) {
                        let _ = actor.mark_deliveries_delivered(
                            vec![req.operation_id.clone()],
                            DeliveryMode::ResumedInPlace,
                            None,
                            chrono::Utc::now().timestamp_millis(),
                        );
                    }
                    sync_main_chat_slot(
                        &ctx.project_host,
                        &req.workspace_id,
                        &req.target_id,
                        ExecutionSlotPhase::Preparing,
                        Some(format!("input-{}", req.operation_id)),
                        Some(false),
                    );
                    ctx.project_host
                        .commit_pending_foreground_timeline(&req.workspace_id);
                    ctx.project_host
                        .emit_conversation_changed(&req.workspace_id, Some(&req.target_id));
                    ctx.project_host
                        .wake_workspace_for_user_input(&req.workspace_id);
                }
            }
            _ => {}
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

pub(crate) fn handle_list(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let req: QueueListRequest = serde_json::from_value(params)
        .map_err(|e| RpcError::invalid_params(format!("invalid worker.queue.list: {e}")))?;
    let supervisor = ctx.project_host.host().supervisor();
    let resp: QueueListResponse = supervisor
        .list_worker_queue(&req)
        .map_err(|e| RpcError::internal_error(format!("{}: {}", e.code, e.detail)))?;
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
                    // Clicking `立即发送` while `Idle + PausedAfterStop`: resume & advance
                    // the promoted message immediately!
                    if let Ok(actor) = actor_for(ctx.project_host.host().data_home()) {
                        let _ = actor.apply_queue_action(peer_store::matter::v11::QueueActionCmd {
                            scope: req.workspace_id.clone(),
                            target_kind: DeliveryTargetKind::MainChat,
                            target_id: req.target_id.clone(),
                            claim_owner: format!("main_chat:{}", ctx.project_host.owner_epoch()),
                            claim_ttl_ms: 120_000,
                            now_ms: chrono::Utc::now().timestamp_millis(),
                            action: peer_store::matter::v11::QueueActionKind::ResumeQueue,
                        });
                    }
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

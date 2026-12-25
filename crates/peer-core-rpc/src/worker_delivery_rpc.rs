//! Strongly typed JSON-RPC handlers for ADR 175 worker follow-up delivery and
//! unified running-turn message queues (`worker.delivery.send`, `worker.queue.list`,
//! `worker.queue.action`), plus zero-polling `worker.queue.delta` push notifications
//! and MainChat FIFO queue draining upon turn completion.

use crate::{project_host::ProjectHostRuntime, protocol::RpcError, server::ServerContext};
use peer_contract::worker_delivery::{
    QueueActionRequest, QueueActionResponse, QueueDeltaNotification, QueueListRequest,
    QueueListResponse, WorkerDeliveryOutcomeKind, WorkerDeliveryTargetKind, WorkerSendRequest,
    WorkerSendResponse,
};
use peer_project_agent::{
    SubmitInputRequest,
    supervisor::delivery::{map_target_kind, row_to_queued_item, unmap_engine_kind},
};
use peer_store::matter::v10::actor_for;
use peer_store::matter::v11::{
    DeliveryEngineKind, DeliveryHeadState, DeliveryMode, DeliverySenderKind, DeliveryTargetKind,
    SettleOrContinueCmd, SettleOrContinueOutcome, SyncHeadCmd,
};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

static QUEUE_DELTA_REV: AtomicU64 = AtomicU64::new(1);

fn next_delta_revision() -> u64 {
    QUEUE_DELTA_REV.fetch_add(1, Ordering::Relaxed)
}

fn resolve_workspace_engine(
    host: &ProjectHostRuntime,
    workspace_id: &str,
) -> (DeliveryEngineKind, bool) {
    let engine = host
        .host()
        .profiles()
        .read(workspace_id)
        .and_then(|p| p.runtime_binding)
        .map(|b| match b.kind {
            peer_protocol::runtime_harness::RuntimeKind::Peer => DeliveryEngineKind::Peer,
            peer_protocol::runtime_harness::RuntimeKind::Codex => DeliveryEngineKind::Codex,
            peer_protocol::runtime_harness::RuntimeKind::ClaudeCode => {
                DeliveryEngineKind::ClaudeCode
            }
            peer_protocol::runtime_harness::RuntimeKind::Acp => DeliveryEngineKind::Acp,
        })
        .unwrap_or(DeliveryEngineKind::Peer);
    (engine, engine.default_mid_turn_steer())
}

pub(crate) fn build_queue_delta(
    data_home: &std::path::Path,
    workspace_id: &str,
    target_kind: WorkerDeliveryTargetKind,
    target_id: &str,
) -> Option<QueueDeltaNotification> {
    let actor = actor_for(data_home).ok()?;
    let store_kind = map_target_kind(target_kind);
    let (head, rows) = actor
        .list_queued_deliveries(workspace_id, store_kind, target_id)
        .ok()?;
    let items = rows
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
        revision: next_delta_revision(),
        items,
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

/// Sync the MainChat delivery head state (`Running` / `Idle`) so `worker.delivery.send`
/// accurately enforces anti-reordering while a MainChat turn is active.
pub(crate) fn sync_main_chat_head(
    host: &ProjectHostRuntime,
    workspace_id: &str,
    conversation_id: &str,
    state: DeliveryHeadState,
    active_turn_id: Option<String>,
) {
    let Ok(actor) = actor_for(host.host().data_home()) else {
        return;
    };
    let (engine_kind, supports_mid_turn_steer) = resolve_workspace_engine(host, workspace_id);
    let now_ms = chrono::Utc::now().timestamp_millis();
    let _ = actor.sync_delivery_head(SyncHeadCmd {
        scope: workspace_id.to_owned(),
        target_kind: DeliveryTargetKind::MainChat,
        target_id: conversation_id.to_owned(),
        matter_id: None,
        run_id: None,
        session_id: Some(conversation_id.to_owned()),
        state,
        engine_kind,
        supports_mid_turn_steer,
        active_turn_id,
        pending_approval: false,
        superseded_by_run_id: None,
        now_ms,
    });
}

/// Called right after a MainChat foreground turn settles in `project_host.rs`.
/// Atomically claims the next single FIFO message from `worker_deliveries` (sole
/// source of truth while queued), submits it into `turn_attempts`/`timeline_outbox`
/// directly below the just-finished assistant reply, and broadcasts `worker.queue.delta`.
pub(crate) fn drain_next_main_chat_queued_delivery(
    host: &Arc<ProjectHostRuntime>,
    workspace_id: &str,
    conversation_id: Option<&str>,
) {
    let conv_id = conversation_id
        .map(str::to_owned)
        .or_else(|| {
            host.host()
                .profiles()
                .read(workspace_id)
                .and_then(|p| p.agent_conversation_id)
        })
        .unwrap_or_else(|| workspace_id.to_owned());
    let Ok(actor) = actor_for(host.host().data_home()) else {
        return;
    };
    let now_ms = chrono::Utc::now().timestamp_millis();
    // Try draining both conversation-keyed and workspace-keyed MainChat queues.
    let mut candidate_targets = vec![conv_id.clone()];
    if conv_id != workspace_id {
        candidate_targets.push(workspace_id.to_owned());
    }
    for target_id in candidate_targets {
        let Ok(res) = actor.try_settle_or_continue(SettleOrContinueCmd {
            scope: workspace_id.to_owned(),
            target_kind: DeliveryTargetKind::MainChat,
            target_id: target_id.clone(),
            claim_owner: format!("main_chat:{}", std::process::id()),
            claim_ttl_ms: 120_000,
            now_ms,
            max_batch: 1,
        }) else {
            continue;
        };
        match res {
            SettleOrContinueOutcome::ContinueWithClaimed { claimed, .. } => {
                if let Some(first) = claimed.first() {
                    let attachments: Vec<Value> =
                        serde_json::from_str(&first.attachments_json).unwrap_or_default();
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
                        host.wake_workspace_for_user_input(workspace_id);
                    }
                    emit_queue_delta(
                        host,
                        workspace_id,
                        WorkerDeliveryTargetKind::MainChat,
                        &target_id,
                    );
                    return;
                }
            }
            SettleOrContinueOutcome::Settled { .. } => {
                emit_queue_delta(
                    host,
                    workspace_id,
                    WorkerDeliveryTargetKind::MainChat,
                    &target_id,
                );
            }
        }
    }
}

pub(crate) fn handle_send(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let req: WorkerSendRequest = serde_json::from_value(params)
        .map_err(|e| RpcError::invalid_params(format!("invalid worker.delivery.send: {e}")))?;

    // For MainChat targets, ensure the delivery head reflects active generation state.
    if req.target_kind == WorkerDeliveryTargetKind::MainChat {
        let running = ctx.project_host.is_workspace_generating(&req.workspace_id);
        sync_main_chat_head(
            &ctx.project_host,
            &req.workspace_id,
            &req.target_id,
            if running {
                DeliveryHeadState::Running
            } else {
                DeliveryHeadState::Idle
            },
            None,
        );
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
        // When an idle/settled target resumes in place, immediately trigger execution!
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
                    .filter_map(|a| serde_json::to_value(a).ok())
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
    if resp.ok && req.interrupt_current == Some(true) {
        if req.target_kind == WorkerDeliveryTargetKind::MainChat {
            ctx.project_host
                .stop_active_workspace_turn(&req.workspace_id);
        } else if let Some(plan) =
            supervisor.find_plan_by_session(&req.workspace_id, &req.target_id)
            && let Some(sid) = plan["delegationOrigin"]["sessionId"].as_str()
        {
            ctx.project_host
                .cancel_live_worker(sid, "user_interrupt_followup");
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

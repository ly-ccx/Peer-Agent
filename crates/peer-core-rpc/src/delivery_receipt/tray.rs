use super::*;
use peer_contract::delivery_receipt::*;
use peer_protocol::delivery_receipt::{tray_query, tray_request};

fn unavailable() -> RpcError {
    RpcError::internal_error("QUEUE_CHANGE_UNCONFIRMED")
}

fn authority(
    ctx: &ServerContext,
    key: &TrayKey,
    method: &str,
) -> Option<(peer_store::SourceRevision, u64)> {
    #[cfg(all(feature = "local-daily", not(feature = "local-acceptance")))]
    if key.target_kind != peer_contract::worker_delivery::WorkerDeliveryTargetKind::MainChat {
        return None;
    }
    super::followup::current(ctx, &key.workspace_id, &key.registration_id, method)
}

pub(crate) fn read(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let key = tray_query(&params).ok_or_else(unavailable)?;
    let before = authority(ctx, &key, QUEUE_CHANGE_READ).ok_or_else(unavailable)?;
    let receipt = ctx
        .project_host
        .host()
        .supervisor()
        .read_tray_change(&key)
        .ok()
        .flatten()
        .ok_or_else(unavailable)?;
    if !receipt.matches(&key) || authority(ctx, &key, QUEUE_CHANGE_READ) != Some(before) {
        return Err(unavailable());
    }
    serde_json::to_value(receipt).map_err(|_| unavailable())
}

fn change(ctx: &ServerContext, params: Value, method: &str) -> Result<Value, RpcError> {
    let req = tray_request(method, &params).ok_or_else(unavailable)?;
    let key = &req.key;
    let ws = &key.workspace_id;
    let before = authority(ctx, key, method).ok_or_else(unavailable)?;
    let host = ctx.project_host.host();
    if !matches!(&req.sender,FollowupSender::Desktop{access_revision,..} if access_revision==&before.1.to_string())
        || !host.holds_lease(ws)
    {
        return Err(unavailable());
    }
    let (answer, claim) = host
        .supervisor()
        .submit_tray_change(&req, ctx.project_host.owner_epoch(), || {
            if key.action == TrayAction::ResumeQueue
                && ctx.project_host.has_live_foreground_slot_in_memory(ws)
            {
                return None;
            }
            if authority(ctx, key, method).as_ref() != Some(&before) {
                return None;
            }
            ctx.hold_followup(method)
        })
        .map_err(|_| unavailable())?;
    if let Some(row) = claim {
        // Only the committing caller receives this claim. A replay, lookup
        // or notification never enters the scheduler.
        ctx.project_host.prepare_claimed_input(row);
    }
    if answer.original != req
        || !answer.matches(key)
        || host
            .supervisor()
            .read_tray_change(key)
            .ok()
            .flatten()
            .as_ref()
            != Some(&answer)
        || authority(ctx, key, method).as_ref() != Some(&before)
    {
        return Err(unavailable());
    }
    crate::worker_delivery_rpc::emit_queue_delta(
        &ctx.project_host,
        ws,
        key.target_kind,
        &key.target_id,
    );
    serde_json::to_value(answer).map_err(|_| unavailable())
}

macro_rules! action {
    ($name:ident, $method:ident) => {
        pub(crate) fn $name(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
            change(ctx, params, $method)
        }
    };
}
action!(prioritize, QUEUE_PRIORITIZE);
action!(remove, QUEUE_REMOVE);
action!(take_back, QUEUE_TAKE_BACK);
action!(resume, QUEUE_CONTINUE);

//! Only an explicit submit can reserve a run. The paired read and a
//! duplicate submit return the original receipt without waking the scheduler.
use super::*;
use peer_protocol::delivery_receipt::{
    CONTINUE_MATTER_WORKER, FollowupKey, FollowupSender, READ_MATTER_CONTINUATION,
    continuation_query, continuation_request,
};
fn unavailable() -> RpcError {
    RpcError::internal_error("WORKER_CONTINUATION_UNCONFIRMED")
}

fn current(
    ctx: &ServerContext,
    k: &FollowupKey,
    method: &str,
) -> Option<(peer_store::SourceRevision, u64)> {
    super::followup::current(ctx, &k.workspace_id, &k.registration_id, method)
}
pub(crate) fn read(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let k = continuation_query(&params).ok_or_else(unavailable)?;
    let before = current(ctx, &k, READ_MATTER_CONTINUATION).ok_or_else(unavailable)?;
    let receipt = ctx
        .project_host
        .host()
        .supervisor()
        .read_matter_continuation(&k)
        .ok()
        .flatten()
        .ok_or_else(unavailable)?;
    if !receipt.matches(&k) || current(ctx, &k, READ_MATTER_CONTINUATION) != Some(before) {
        return Err(unavailable());
    }
    serde_json::to_value(receipt).map_err(|_| unavailable())
}

pub(crate) fn submit(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let req = continuation_request(&params).ok_or_else(unavailable)?;
    let k = &req.origin.key;
    let host = ctx.project_host.host();
    let ws = &k.workspace_id;
    let before = current(ctx, k, CONTINUE_MATTER_WORKER).ok_or_else(unavailable)?;
    if !matches!(&req.origin.sender, FollowupSender::Desktop{access_revision,..} if access_revision==&before.1.to_string())
        || !host.holds_lease(ws)
    {
        return Err(unavailable());
    }
    let fresh = host
        .supervisor()
        .submit_matter_continuation(&req, || {
            if current(ctx, k, CONTINUE_MATTER_WORKER).as_ref() != Some(&before) {
                return None;
            }
            ctx.hold_followup(CONTINUE_MATTER_WORKER)
        })
        .map_err(|e| match e.code {
            "worker_report_unconfirmed"
            | "worker_delivery_unconfirmed"
            | "session_state_changed"
            | "follow_up_claimed"
            | "worktree_identity_unavailable"
            | "frozen_runtime_unavailable"
            | "worker_checkpoint_unavailable"
            | "invalid_input" => RpcError::invalid_params(e.code),
            "INPUT_TOO_LARGE" => RpcError::invalid_params("invalid_input"),
            _ => unavailable(),
        })?;
    if fresh {
        crate::worker_delivery_rpc::emit_worker_send_delta_from_control(
            ctx,
            ws,
            &k.session_id,
            true,
        );
        ctx.project_host.promote_and_spawn_queued_workers(ws);
    }
    let answer = host
        .supervisor()
        .read_matter_continuation(k)
        .ok()
        .flatten()
        .ok_or_else(unavailable)?;
    if answer.original != req.origin
        || !answer.matches(k)
        || current(ctx, k, CONTINUE_MATTER_WORKER) != Some(before)
    {
        return Err(unavailable());
    }
    serde_json::to_value(answer).map_err(|_| unavailable())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn continuation_offer_requires_read_and_never_enables_isolated_writes() {
        let mut offer = serde_json::json!({"continueMatterWorker":CONTINUE_MATTER_WORKER});
        assert!(!FollowupOffer::from_params(&offer).includes(CONTINUE_MATTER_WORKER));
        offer["matterContinuationRead"] = Value::from(READ_MATTER_CONTINUATION);
        let mut names = vec![];
        FollowupOffer::from_params(&offer).extend(&mut names);
        assert_eq!(names, [READ_MATTER_CONTINUATION, CONTINUE_MATTER_WORKER]);
    }
}

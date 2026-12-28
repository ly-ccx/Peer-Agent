//! Two narrow formats for the already authenticated local acceptance daemon.
//! An active-run queue insertion cannot claim, drain or dispatch a message.
use super::*;
use peer_protocol::delivery_receipt::{
    FollowupKey, MATTER_FOLLOWUP, MATTER_FOLLOWUP_READ, followup_query, followup_request,
};

#[derive(Clone, Copy, Default)]
pub(crate) struct FollowupOffer {
    read: bool,
    queue: bool,
}
impl FollowupOffer {
    pub(crate) fn from_params(params: &Value) -> Self {
        let read = params["matterFollowupRead"] == MATTER_FOLLOWUP_READ;
        Self {
            read,
            queue: read && params["queueMatterFollowup"] == MATTER_FOLLOWUP,
        }
    }

    pub(crate) fn includes(&self, method: &str) -> bool {
        match method {
            MATTER_FOLLOWUP => self.queue,
            MATTER_FOLLOWUP_READ => self.read,
            _ => false,
        }
    }

    pub(crate) fn extend(&self, domains: &mut Vec<String>) {
        for method in [MATTER_FOLLOWUP_READ, MATTER_FOLLOWUP] {
            if self.includes(method) {
                domains.push(method.into())
            }
        }
    }
}

fn unavailable() -> RpcError {
    RpcError::internal_error("WORKER_DELIVERY_UNCONFIRMED")
}

fn current(
    ctx: &ServerContext,
    k: &FollowupKey,
    method: &str,
) -> Option<peer_store::SourceRevision> {
    if peer_store::ReadDeadline::expired() {
        return None;
    }
    let host = ctx.project_host.host();
    let (profile, revision) = host
        .profiles()
        .read_strict_with_revision(&k.workspace_id)
        .ok()??;
    if !profile.is_active()
        || profile.workspace_id != k.workspace_id
        || profile.registration_id.as_ref() != Some(&k.registration_id)
    {
        return None;
    }
    let _connection = ctx.hold_followup(method)?;
    Some(revision)
}

pub(crate) fn read_followup(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let k = followup_query(&params).ok_or_else(unavailable)?;
    let before = current(ctx, &k, MATTER_FOLLOWUP_READ).ok_or_else(unavailable)?;
    let answer = ctx
        .project_host
        .host()
        .supervisor()
        .read_matter_followup(&k)
        .ok()
        .flatten()
        .ok_or_else(unavailable)?;
    if current(ctx, &k, MATTER_FOLLOWUP_READ).as_ref() != Some(&before) {
        return Err(unavailable());
    }
    serde_json::to_value(answer).map_err(|_| unavailable())
}

pub(crate) fn queue_followup(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let req = followup_request(&params).ok_or_else(unavailable)?;
    let k = &req.origin.key;
    let before = current(ctx, k, MATTER_FOLLOWUP).ok_or_else(unavailable)?;
    let host = ctx.project_host.host();
    if !host.holds_lease(&k.workspace_id) {
        return Err(unavailable());
    }
    let answer = host
        .supervisor()
        .submit_bound_matter_followup(&req, || ctx.hold_followup(MATTER_FOLLOWUP))
        .map_err(|e| match e {
            peer_store::matter::MatterStoreError::OperationConflict => {
                RpcError::invalid_params("OPERATION_CONFLICT")
            }
            _ => unavailable(),
        })?;
    if host
        .supervisor()
        .read_matter_followup(k)
        .ok()
        .flatten()
        .as_ref()
        != Some(&answer)
        || current(ctx, k, MATTER_FOLLOWUP).as_ref() != Some(&before)
    {
        return Err(unavailable());
    }
    serde_json::to_value(answer).map_err(|_| unavailable())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn followup_offers_are_independent_and_strict() {
        for p in [
            json!({}),
            json!({"queueMatterFollowup":MATTER_FOLLOWUP}),
            json!({"matterFollowupRead":"worker.delivery.send"}),
            json!({"matterFollowupRead":null}),
            json!({"desktopInput":peer_contract::delivery_receipt::SCOPED_INPUT}),
        ] {
            let mut domains = vec![];
            FollowupOffer::from_params(&p).extend(&mut domains);
            assert!(domains.is_empty());
        }
        let read = FollowupOffer::from_params(&json!({"matterFollowupRead":MATTER_FOLLOWUP_READ}));
        assert!(read.includes(MATTER_FOLLOWUP_READ));
        assert!(!read.includes(MATTER_FOLLOWUP));
        let k = json!({"workspaceId":"ws","registrationId":"b","logicalConversationId":"l","matterId":"m","runId":"r","sessionId":"r","epoch":"0","operationId":"o"});
        assert!(followup_query(&k).is_some());
        assert!(followup_request(&k).is_none());
        for (field, v) in [
            ("text", json!("do not send")),
            ("operationId", Value::Null),
            ("epoch", json!(0)),
            ("epoch", json!("01")),
            ("epoch", json!("1")),
            ("registrationId", json!(" ")),
        ] {
            let mut bad = k.clone();
            bad[field] = v;
            assert!(followup_query(&bad).is_none())
        }
        assert!(!peer_protocol::directory::frame(br#"{"jsonrpc":"2.0","id":1,"method":"deliveryReceipt.matterFollowupRead","params":{"epoch":"0","\u0065poch":"0"}}"#,false));
    }
}

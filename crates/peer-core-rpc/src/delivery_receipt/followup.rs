//! The authenticated desktop negotiates settled continuations separately
//! from isolated live-worker follow-ups.
//! An active-run queue insertion cannot claim, drain or dispatch a message.
use super::*;
use peer_protocol::delivery_receipt::{
    CONTINUE_MATTER_WORKER, FOLLOWUP_PLAN, MATTER_FOLLOWUP, MATTER_FOLLOWUP_READ,
    QUEUE_CHANGE_READ, QUEUE_CHANGES, READ_MATTER_CONTINUATION, STANDALONE_FOLLOWUP,
    STANDALONE_FOLLOWUP_READ,
};
#[cfg(feature = "local-acceptance")]
use peer_protocol::delivery_receipt::{
    followup_query, followup_request,
    followup_subject, standalone_query, standalone_request,
};

#[derive(Clone, Copy, Default)]
pub(crate) struct FollowupOffer {
    read: bool,
    queue: bool,
    standalone_read: bool,
    standalone_queue: bool,
    plan: bool,
    continuation_read: bool,
    continuation: bool,
    tray_read: bool,
    tray: [bool; QUEUE_CHANGES.len()],
}
impl FollowupOffer {
    pub(crate) fn from_params(params: &Value) -> Self {
        let read = cfg!(feature = "local-acceptance") && params["matterFollowupRead"] == MATTER_FOLLOWUP_READ;
        let standalone_read = cfg!(feature = "local-acceptance") && params["standaloneFollowupRead"] == STANDALONE_FOLLOWUP_READ;
        let plan = (read || standalone_read) && params["followupPlan"] == FOLLOWUP_PLAN;
        let continuation_read = cfg!(all(
            feature = "local-daily",
            target_os = "macos",
            not(feature = "local-acceptance")
        )) && params["matterContinuationRead"] == READ_MATTER_CONTINUATION;
        let tray_read = params["queueChangeRead"] == QUEUE_CHANGE_READ;
        let changes = params["queueChanges"].as_array().filter(|items| {
            items.len() <= QUEUE_CHANGES.len()
                && items.iter().enumerate().all(|(index, v)| {
                    v.as_str().is_some_and(|name| QUEUE_CHANGES.contains(&name))
                        && !items[..index].contains(v)
                })
        });
        Self {
            continuation_read,
            continuation: continuation_read
                && params["continueMatterWorker"] == CONTINUE_MATTER_WORKER,
            tray_read,
            tray: QUEUE_CHANGES
                .map(|m| tray_read && changes.is_some_and(|c| c.iter().any(|s| s == m))),
            read,
            queue: plan && read && params["queueMatterFollowup"] == MATTER_FOLLOWUP,
            standalone_read,
            standalone_queue: plan
                && standalone_read
                && params["queueStandaloneFollowup"] == STANDALONE_FOLLOWUP,
            plan,
        }
    }

    pub(crate) fn includes(&self, method: &str) -> bool {
        match method {
            READ_MATTER_CONTINUATION => self.continuation_read,
            CONTINUE_MATTER_WORKER => self.continuation,
            MATTER_FOLLOWUP => self.queue,
            MATTER_FOLLOWUP_READ => self.read,
            STANDALONE_FOLLOWUP => self.standalone_queue,
            STANDALONE_FOLLOWUP_READ => self.standalone_read,
            FOLLOWUP_PLAN => self.plan,
            QUEUE_CHANGE_READ => self.tray_read,
            _ => QUEUE_CHANGES
                .iter()
                .position(|&m| m == method)
                .is_some_and(|i| self.tray[i]),
        }
    }

    pub(crate) fn extend(&self, domains: &mut Vec<String>) {
        for method in [
            READ_MATTER_CONTINUATION,
            CONTINUE_MATTER_WORKER,
            MATTER_FOLLOWUP_READ,
            MATTER_FOLLOWUP,
            STANDALONE_FOLLOWUP_READ,
            STANDALONE_FOLLOWUP,
            FOLLOWUP_PLAN,
            QUEUE_CHANGE_READ,
        ]
        .into_iter()
        .chain(QUEUE_CHANGES)
        {
            if self.includes(method) {
                domains.push(method.into())
            }
        }
    }
}

#[cfg(feature = "local-acceptance")]
fn unavailable() -> RpcError {
    RpcError::internal_error("WORKER_DELIVERY_UNCONFIRMED")
}

pub(super) fn current(
    ctx: &ServerContext,
    workspace: &str,
    registration: &str,
    method: &str,
) -> Option<(peer_store::SourceRevision, u64)> {
    if peer_store::ReadDeadline::expired() {
        return None;
    }
    let host = ctx.project_host.host();
    let (profile, revision) = host
        .profiles()
        .read_strict_with_revision(workspace)
        .ok()??;
    if !profile.is_active()
        || profile.workspace_id != workspace
        || profile.registration_id.as_deref() != Some(registration)
    {
        return None;
    }
    let policy = peer_store::PolicyStore::new(host.data_home())
        .read_existing(workspace)
        .ok()?;
    if policy.workspace_id != workspace
        || (QUEUE_CHANGES.contains(&method)
            && policy.access_level == peer_protocol::LocalAccessLevel::RestrictedLocal)
    {
        return None;
    }
    let _connection = ctx.hold_followup(method)?;
    Some((revision, policy.revision))
}

#[cfg(any(test, feature = "local-acceptance"))]
fn writer_matches(sender: &peer_contract::delivery_receipt::FollowupSender, revision: u64) -> bool {
    matches!(sender,peer_contract::delivery_receipt::FollowupSender::Desktop{access_revision,..}
        if access_revision == &revision.to_string())
}

#[cfg(feature = "local-acceptance")]
pub(crate) fn read_followup(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let k = followup_query(&params).ok_or_else(unavailable)?;
    let access = || {
        current(
            ctx,
            &k.workspace_id,
            &k.registration_id,
            MATTER_FOLLOWUP_READ,
        )
    };
    let before = access().ok_or_else(unavailable)?;
    let answer = ctx
        .project_host
        .host()
        .supervisor()
        .read_matter_followup(&k)
        .ok()
        .flatten()
        .ok_or_else(unavailable)?;
    if access().as_ref() != Some(&before) {
        return Err(unavailable());
    }
    serde_json::to_value(answer).map_err(|_| unavailable())
}

#[cfg(feature = "local-acceptance")]
pub(crate) fn queue_followup(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let req = followup_request(&params).ok_or_else(unavailable)?;
    let k = &req.origin.key;
    let access = || current(ctx, &k.workspace_id, &k.registration_id, MATTER_FOLLOWUP);
    let before = access().ok_or_else(unavailable)?;
    let host = ctx.project_host.host();
    if !host.holds_lease(&k.workspace_id) || !writer_matches(&req.origin.sender, before.1) {
        return Err(unavailable());
    }
    let answer = host
        .supervisor()
        .submit_bound_matter_followup(&req, || {
            if access().as_ref() != Some(&before) {
                return None;
            }
            ctx.hold_followup(MATTER_FOLLOWUP)
        })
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
        || access().as_ref() != Some(&before)
    {
        return Err(unavailable());
    }
    crate::worker_delivery_rpc::emit_queue_delta(
        &ctx.project_host,
        &k.workspace_id,
        peer_contract::worker_delivery::WorkerDeliveryTargetKind::MatterRun,
        &k.run_id,
    );
    serde_json::to_value(answer).map_err(|_| unavailable())
}

#[cfg(feature = "local-acceptance")]
pub(crate) fn read_plan(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let subject = followup_subject(&params).ok_or_else(unavailable)?;
    let access = || {
        // Read permission for one target kind must not reveal the other one.
        drop(ctx.hold_followup(subject.read_method())?);
        current(
            ctx,
            &subject.workspace_id,
            &subject.registration_id,
            FOLLOWUP_PLAN,
        )
    };
    let before = access().ok_or_else(unavailable)?;
    let plan = ctx
        .project_host
        .host()
        .supervisor()
        .observe_followup_plan(&subject)
        .map_err(|_| unavailable())?;
    if !plan.matches(&subject) || access().as_ref() != Some(&before) {
        return Err(unavailable());
    }
    serde_json::to_value(plan).map_err(|_| unavailable())
}

#[cfg(feature = "local-acceptance")]
pub(crate) fn read_standalone(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let key = standalone_query(&params).ok_or_else(unavailable)?;
    let s = &key.subject;
    let access = || {
        current(
            ctx,
            &s.workspace_id,
            &s.registration_id,
            STANDALONE_FOLLOWUP_READ,
        )
    };
    let before = access().ok_or_else(unavailable)?;
    let answer = ctx
        .project_host
        .host()
        .supervisor()
        .read_bound_standalone_followup(&key)
        .ok()
        .flatten()
        .ok_or_else(unavailable)?;
    if access().as_ref() != Some(&before) {
        return Err(unavailable());
    }
    serde_json::to_value(answer).map_err(|_| unavailable())
}

#[cfg(feature = "local-acceptance")]
pub(crate) fn queue_standalone(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let req = standalone_request(&params).ok_or_else(unavailable)?;
    let key = req.origin.key();
    let s = &key.subject;
    let access = || {
        current(
            ctx,
            &s.workspace_id,
            &s.registration_id,
            STANDALONE_FOLLOWUP,
        )
    };
    let before = access().ok_or_else(unavailable)?;
    let host = ctx.project_host.host();
    if !host.holds_lease(&s.workspace_id) || !writer_matches(&req.origin.sender, before.1) {
        return Err(unavailable());
    }
    let supervisor = host.supervisor();
    let answer = supervisor
        .submit_bound_standalone_followup(&req, || {
            if access().as_ref() != Some(&before) {
                return None;
            }
            ctx.hold_followup(STANDALONE_FOLLOWUP)
        })
        .map_err(|e| match e {
            peer_store::matter::MatterStoreError::OperationConflict => {
                RpcError::invalid_params("OPERATION_CONFLICT")
            }
            _ => unavailable(),
        })?;
    if supervisor
        .read_bound_standalone_followup(&key)
        .ok()
        .flatten()
        .as_ref()
        != Some(&answer)
        || access().as_ref() != Some(&before)
    {
        return Err(unavailable());
    }
    crate::worker_delivery_rpc::emit_queue_delta(
        &ctx.project_host,
        &s.workspace_id,
        peer_contract::worker_delivery::WorkerDeliveryTargetKind::StandaloneWorker,
        &s.session_id,
    );
    serde_json::to_value(answer).map_err(|_| unavailable())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn tray_controls_require_the_reader_and_each_exact_offer() {
        let sender = peer_contract::delivery_receipt::FollowupSender::Desktop {
            client: "1".into(),
            connection: "2".into(),
            generation: "3".into(),
            attachment: "4".into(),
            access_revision: "5".into(),
            incarnation: "6".into(),
        };
        assert!(writer_matches(&sender, 5));
        assert!(!writer_matches(&sender, 6));
        for method in QUEUE_CHANGES {
            let offer = FollowupOffer::from_params(&json!({
                "queueChangeRead":QUEUE_CHANGE_READ, "queueChanges":[method]
            }));
            let mut names = Vec::new();
            offer.extend(&mut names);
            assert_eq!(names, [QUEUE_CHANGE_READ, method]);
            for bad in [
                json!({"queueChanges":[method]}),
                json!({"queueChangeRead":"worker.queue.list","queueChanges":[method]}),
                json!({"queueChangeRead":QUEUE_CHANGE_READ,"queueChanges":[method,method]}),
                json!({"queueChangeRead":QUEUE_CHANGE_READ,"queueChanges":[method,"worker.queue.action"]}),
                json!({"queueChangeRead":QUEUE_CHANGE_READ,"queueChanges":method}),
            ] {
                let offer = FollowupOffer::from_params(&bad);
                assert!(!QUEUE_CHANGES.iter().any(|m| offer.includes(m)));
            }
        }
    }

    #[cfg(all(feature = "local-daily", not(feature = "local-acceptance")))]
    #[test]
    fn daily_offers_cannot_negotiate_worker_actions() {
        let offer = FollowupOffer::from_params(&json!({
            "matterFollowupRead":MATTER_FOLLOWUP_READ, "queueMatterFollowup":MATTER_FOLLOWUP,
            "standaloneFollowupRead":STANDALONE_FOLLOWUP_READ,
            "queueStandaloneFollowup":STANDALONE_FOLLOWUP, "followupPlan":FOLLOWUP_PLAN,
            "queueChangeRead":QUEUE_CHANGE_READ, "queueChanges":QUEUE_CHANGES,
        }));
        let mut selected = Vec::new();
        offer.extend(&mut selected);
        assert_eq!(selected.len(), QUEUE_CHANGES.len() + 1);
        assert!(offer.includes(QUEUE_CHANGE_READ));
        assert!(QUEUE_CHANGES.iter().all(|method| offer.includes(method)));
        assert!(!offer.includes(MATTER_FOLLOWUP) && !offer.includes(STANDALONE_FOLLOWUP));
    }

    #[cfg(feature = "local-acceptance")]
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
        for plan in [Value::Null, json!("worker.queue.list")] {
            let partial = FollowupOffer::from_params(&json!({
                "matterFollowupRead":MATTER_FOLLOWUP_READ,
                "queueMatterFollowup":MATTER_FOLLOWUP,
                "standaloneFollowupRead":STANDALONE_FOLLOWUP_READ,
                "queueStandaloneFollowup":STANDALONE_FOLLOWUP,
                "followupPlan":plan,
            }));
            let mut names = Vec::new();
            partial.extend(&mut names);
            assert_eq!(names, [MATTER_FOLLOWUP_READ, STANDALONE_FOLLOWUP_READ]);
        }
        let mixed = FollowupOffer::from_params(&json!({
            "matterFollowupRead":MATTER_FOLLOWUP_READ,
            "queueStandaloneFollowup":STANDALONE_FOLLOWUP,
            "followupPlan":FOLLOWUP_PLAN,
        }));
        assert!(mixed.includes(FOLLOWUP_PLAN));
        assert!(!mixed.includes(STANDALONE_FOLLOWUP_READ));
        assert!(!mixed.includes(STANDALONE_FOLLOWUP));
        let standalone = FollowupOffer::from_params(&json!({
            "standaloneFollowupRead":STANDALONE_FOLLOWUP_READ,
            "queueStandaloneFollowup":STANDALONE_FOLLOWUP,
            "followupPlan":FOLLOWUP_PLAN,
        }));
        let mut domains = vec![];
        standalone.extend(&mut domains);
        assert_eq!(
            domains,
            [STANDALONE_FOLLOWUP_READ, STANDALONE_FOLLOWUP, FOLLOWUP_PLAN]
        );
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

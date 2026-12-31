//! One authority for daily matter continuations. Routing never infers an
//! engine or a resumed native session from an application conversation id.
use super::{runtime_identity::WorkerSelection, *};
use peer_contract::delivery_receipt::ContinuationOrigin;
#[cfg(all(target_os = "macos", feature = "local-daily"))]
use peer_contract::delivery_receipt::{ContinuationReceipt, FollowupKey, MatterContinuation};
use peer_contract::worker_delivery::{
    WorkerDeliveryOutcomeKind, WorkerSendRequest, WorkerSendResponse,
};
use peer_protocol::runtime_harness::RuntimeKind;
use peer_store::matter::{
    v10::{MatterRedispatch, RedispatchIssue},
    v11::{DeliveryEngineKind, EnqueueDeliveryCmd},
};

fn changed() -> ProjectError {
    ProjectError::code("session_state_changed")
}

fn history_input(
    session: &str,
    epoch: u64,
    role: &str,
    delivery: &str,
    text: &str,
    at: &str,
) -> Result<Value, ProjectError> {
    let sender = match role {
        "user" => followup::SessionMessageSender::User,
        "parent_bot" => followup::SessionMessageSender::ParentBot,
        _ => return Err(changed()),
    };
    if epoch == 0 || session.trim().is_empty() {
        return Err(changed());
    }
    Ok(json!({
        "id":format!("worker-followup-{session}-{epoch}"),"role":"user","kind":"user_followup",
        "senderRole":sender.role_str(),"senderKind":sender.kind_str(),"content":text,"followUpEpoch":epoch,
        "deliveryId":delivery,"attachments":[],"createdAt":at,
    }))
}

pub(super) fn engine(plan: &Value) -> Result<DeliveryEngineKind, ProjectError> {
    let o = &plan["delegationOrigin"];
    let binding = &o["workerRuntimeSelection"]["binding"];
    if binding.is_null() && o["matterId"].is_null() {
        // Classic standalone workers predate manifest bindings.
        return Ok(delivery::engine_kind_from_str(
            o["executorKind"].as_str().unwrap_or("peer"),
        ));
    }
    let kind: RuntimeKind = serde_json::from_value(binding["kind"].clone())
        .map_err(|_| ProjectError::code("invalid_runtime_binding"))?;
    Ok(match kind {
        RuntimeKind::Peer => DeliveryEngineKind::Peer,
        RuntimeKind::Codex => DeliveryEngineKind::Codex,
        RuntimeKind::ClaudeCode => DeliveryEngineKind::ClaudeCode,
        RuntimeKind::Acp => DeliveryEngineKind::Acp,
    })
}

impl SessionSupervisor {
    pub(super) fn reserve_matter_followup<G>(
        &self,
        req: &WorkerSendRequest,
        plan: &Value,
        d: &EnqueueDeliveryCmd,
        desktop: Option<&ContinuationOrigin>,
        pin: impl FnOnce() -> Option<G>,
    ) -> Result<WorkerSendResponse, ProjectError> {
        if !cfg!(all(target_os = "macos", feature = "local-daily")) {
            return Err(ProjectError::code("UPGRADE_REQUIRED"));
        }
        if !req.attachments.is_empty() {
            return Err(ProjectError::code("worker_attachments_unsupported"));
        }
        let id = plan["planId"].as_str().ok_or_else(changed)?;
        let origin = &plan["delegationOrigin"];
        let epoch = origin["followUpEpoch"].as_u64().ok_or_else(changed)?;
        if req.target_id != d.target_id
            || origin["workspaceId"] != d.scope
            || origin["sessionId"] != d.target_id
            || origin["matterId"].as_str() != d.matter_id.as_deref()
            || req.expected_epoch.is_some_and(|e| e != epoch)
            || self.has_live_episode(plan)
        {
            return Err(changed());
        }
        self.guard_handoff_plan(plan)?;
        let binding = &plan["deliveryBinding"];
        if binding["isolationDiagnostic"].is_object()
            || !(binding["executionIsolation"] == "none"
                || (binding["executionIsolation"] == "worktree"
                    && worktree::verify_binding(binding)))
        {
            return Err(ProjectError::code("worktree_identity_unavailable"));
        }
        let selected = &origin["workerRuntimeSelection"];
        let selection: WorkerSelection = serde_json::from_value(selected.clone())
            .map_err(|_| ProjectError::code("invalid_runtime_binding"))?;
        let instance = peer_runtime::manifest::RuntimeInstanceStore::new(&self.data_home)
            .freeze(Some(&selection.binding))
            .map_err(|error| ProjectError::code(error.code))?;
        if selection.origin.is_some()
            || crate::sha256_json(&json!(instance.instance.settings)) != selection.fingerprint
        {
            return Err(ProjectError::code("frozen_runtime_unavailable"));
        }
        if d.engine_kind == DeliveryEngineKind::Peer && self.load_worker_checkpoint(plan)?.is_none()
        {
            return Err(ProjectError::code("worker_checkpoint_unavailable"));
        }
        let cmd = MatterRedispatch {
            task: self.next_task_access(plan, epoch.checked_add(1).ok_or_else(changed)?)?,
            delivery: d,
            plan: id,
            epoch,
            run: plan["checkpointRun"].as_str().ok_or_else(changed)?,
            version: plan["checkpointVersion"].as_u64().ok_or_else(changed)?,
            binding,
            selection: selected,
            conversation: origin["workerConversationId"]
                .as_str()
                .ok_or_else(changed)?,
        };
        // Reject an unrecordable input before claiming a queue slot. Use the
        // same record, sender identity and encoder as the restart-safe append.
        let at = now_iso();
        let row = history_input(
            cmd.conversation,
            epoch.checked_add(1).ok_or_else(changed)?,
            d.sender_kind.as_str(),
            &d.delivery_id,
            &d.body_text,
            &at,
        )?;
        peer_store::ConversationStore::validate_project_message(&row, &at).map_err(
            |err| match err {
                peer_store::StoreError::HistoryLimit => ProjectError::code("INPUT_TOO_LARGE"),
                _ => ProjectError::code("invalid_input"),
            },
        )?;
        let receipt = checkpoint::worker_store(&self.data_home)
            .reserve_matter_continuation(&cmd, desktop, || {
                let connection = pin()?;
                let (registration, _, profile) = crate::BotProfileStore::new(&self.data_home)
                    .try_hold_worker_registration(&d.scope)?;
                if desktop.is_some_and(|source| source.key.registration_id != registration) {
                    return None;
                }
                Some((connection, profile))
            })
            .map_err(|err| match err {
                RedispatchIssue::Report => ProjectError::code("worker_report_unconfirmed"),
                RedispatchIssue::Delivery => ProjectError::code("worker_delivery_unconfirmed"),
                RedispatchIssue::Invalid => ProjectError::code("invalid_input"),
                RedispatchIssue::Stale => changed(),
                RedispatchIssue::Store(e) => crate::worktree::workbench::store_error(e),
            })?;
        Ok(WorkerSendResponse {
            ok: true,
            delivery_id: d.delivery_id.clone(),
            target_kind: req.target_kind,
            target_id: d.target_id.clone(),
            outcome: WorkerDeliveryOutcomeKind::QueuedForNextTurn,
            target_epoch: receipt.epoch,
            queue_seq: Some(receipt.seq),
            reason: Some("worker_followup_reserved".into()),
            ..Default::default()
        })
    }

    // Publish the durable checkpoint to the local transcript before the
    // receiver runs. A restart can repeat this append, never the old command.
    pub(super) fn publish_matter_followup(&self, plan: &Value) -> Result<(), ProjectError> {
        let origin = &plan["delegationOrigin"];
        let Some(delivery) = origin["followUpDeliveryId"].as_str() else {
            return Ok(());
        };
        let Some(text) = origin["followUpPrompt"].as_str() else {
            return Ok(());
        };
        let session = origin["workerConversationId"]
            .as_str()
            .ok_or_else(changed)?;
        let epoch = origin["followUpEpoch"].as_u64().ok_or_else(changed)?;
        if !origin["matterId"].is_string() {
            return Err(changed());
        }
        let role = origin["followUpSender"].as_str().ok_or_else(changed)?;
        let row = history_input(session, epoch, role, delivery, text, &now_iso())?;
        self.append_session_input(session, row)
    }
}
#[cfg(all(target_os = "macos", feature = "local-daily"))]
impl SessionSupervisor {
    pub fn read_matter_continuation(
        &self,
        k: &FollowupKey,
    ) -> Result<Option<ContinuationReceipt>, ProjectError> {
        checkpoint::worker_store(&self.data_home)
            .require(
                &k.workspace_id,
                peer_store::matter::MatterQuery::original_continuation(k.clone()),
            )
            .map_err(crate::worktree::workbench::store_error)
    }

    /// true is a commit edge, never returned for a read or a replay.
    pub fn submit_matter_continuation<G>(
        &self,
        request: &MatterContinuation,
        pin: impl FnOnce() -> Option<G>,
    ) -> Result<bool, ProjectError> {
        let k = &request.origin.key;
        if !request.origin.valid()
            || peer_protocol::delivery_receipt::followup_digest(&request.text, &[])
                != request.origin.content_sha256
        {
            return Err(ProjectError::code("invalid_input"));
        }
        if let Some(answer) = self.read_matter_continuation(k)? {
            return if answer.original == request.origin {
                Ok(false)
            } else {
                Err(changed())
            };
        }
        let req = WorkerSendRequest {
            workspace_id: k.workspace_id.clone(),
            target_kind: peer_contract::worker_delivery::WorkerDeliveryTargetKind::MatterRun,
            target_id: k.session_id.clone(),
            matter_id: Some(k.matter_id.clone()),
            operation_id: k.operation_id.clone(),
            expected_epoch: k.predecessor_epoch(),
            text: request.text.clone(),
            intent: Some(peer_contract::worker_delivery::WorkerDeliveryIntent::Followup),
            ..Default::default()
        };
        let reply = self.route_worker_message(
            &req,
            peer_store::matter::v11::DeliverySenderKind::User,
            "owner",
            true,
            Some(&request.origin),
            pin,
        )?;
        if !reply.ok || reply.deduped || reply.reason.as_deref() != Some("worker_followup_reserved")
        {
            return Err(changed());
        }
        Ok(true)
    }
}

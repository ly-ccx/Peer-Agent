use super::{RemoteAccess, RevokeDevice, projection::approval_projection};
use crate::{RpcError, server::CoreEngine};
use peer_client_core::{
    ApprovalDecision, ApprovalReceipt, DeviceGrant, DispatchReceipt, Error, HandoffCommit,
    HandoffTarget, MessageInput, MutationState, PushSubscription, Rejection,
    RemoteErrorCode as Code, RemoteRequest, RemoteResponse, ResolveApproval, RiskLevel,
    SendMessage, StopReceipt, StopTarget, verify_approval_proof,
};
use peer_project_agent::is_valid_workspace_id;
use peer_protocol::runtime_harness::RuntimeBinding;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{sync::Arc, time::Duration};
use uuid::Uuid;

type Result<T> = std::result::Result<T, Rejection>;

impl RemoteAccess {
    pub(super) fn core(&self) -> peer_client_core::Result<Arc<CoreEngine>> {
        self.core
            .get()
            .and_then(std::sync::Weak::upgrade)
            .filter(|core| !core.is_draining())
            .ok_or(Error::Offline)
    }

    fn grant_active(&self, grant: &DeviceGrant) -> Result<()> {
        let state = self.store.read()?;
        if !state.config.enabled || !state.devices.iter().any(|row| row.grant.id() == grant.id()) {
            return Err(Code::DeviceRevoked.into());
        }
        Ok(())
    }

    pub(super) async fn dispatch(
        &self,
        grant: &DeviceGrant,
        request: RemoteRequest,
    ) -> RemoteResponse {
        match self.dispatch_allowed(grant, request).await {
            Ok(response) => response,
            Err(rejection) => RemoteResponse::Rejected(rejection),
        }
    }

    async fn dispatch_allowed(
        &self,
        grant: &DeviceGrant,
        request: RemoteRequest,
    ) -> Result<RemoteResponse> {
        self.grant_active(grant)?;
        let core = self.core()?;
        match request {
            RemoteRequest::LogicalSnapshotV2 {
                workspace_id,
                sources,
                cursor,
            } => {
                let ctx = core.context_for_client(0);
                let snapshot = tokio::task::spawn_blocking(move || {
                    super::projection::logical_snapshot(&ctx, workspace_id, sources, cursor)
                })
                .await
                .map_err(|_| Code::HostUnreachable)?
                .map_err(core_error)?;
                self.grant_active(grant)?;
                Ok(RemoteResponse::LogicalSnapshotV2(Box::new(snapshot)))
            }
            RemoteRequest::Sync { after_seq }
            | RemoteRequest::SyncDelta {
                since_event_seq: after_seq,
            } => Ok(self.sync_projection(Some(after_seq)).await?),
            RemoteRequest::SyncSnapshot => Ok(self.sync_projection(None).await?),
            RemoteRequest::SyncSnapshotPage { event_seq, offset } => Ok(self
                .projection
                .lock()
                .await
                .snapshot_page(event_seq, offset)?),
            RemoteRequest::SendMessage(message) => self.send_message(&core, grant, message).await,
            RemoteRequest::Dispatch { mutation } => {
                let MutationState::DispatchedUnknown { dispatch_id } = mutation.state else {
                    return Err(Code::InvalidInput.into());
                };
                let MessageInput::Text(text) = mutation.input else {
                    return Err(Code::InvalidInput.into());
                };
                if dispatch_id.is_nil() {
                    return Err(Code::InvalidInput.into());
                }
                self.send_message(
                    &core,
                    grant,
                    SendMessage {
                        client_mutation_id: mutation.client_mutation_id,
                        workspace_id: mutation.target_id,
                        conversation_id: None,
                        text,
                        engine: None,
                    },
                )
                .await
            }
            RemoteRequest::Reconcile {
                client_mutation_id,
                dispatch_id,
            } => {
                if client_mutation_id.is_nil() || dispatch_id.is_nil() {
                    return Err(Code::InvalidInput.into());
                }
                let workspace = self
                    .store
                    .read()?
                    .devices
                    .iter()
                    .find(|device| device.grant.id() == grant.id())
                    .and_then(|device| device.mutations.get(&client_mutation_id))
                    .map(|binding| binding.workspace.clone())
                    .ok_or_else(|| Rejection::from(Code::OutcomeUnknown))?;
                let input_id = input_id(grant, client_mutation_id);
                let ctx = core.context_for_client(0);
                let admitted = tokio::task::spawn_blocking(move || {
                    ctx.project_host
                        .host()
                        .inputs()
                        .list(&workspace)
                        .ok()
                        .is_some_and(|inputs| inputs.iter().any(|input| input.input_id == input_id))
                })
                .await
                .map_err(|_| Rejection::from(Code::OutcomeUnknown))?;
                if !admitted {
                    return Err(Code::OutcomeUnknown.into());
                }
                Ok(acknowledged(grant, client_mutation_id))
            }
            // Legacy attestations omit the revision and nonce. They cannot
            // authorize a D3 approval and the old FFI method remains callable.
            RemoteRequest::Approval(_) => Err(Code::ApprovalStaleRevision.into()),
            RemoteRequest::ResolveApproval(request) => self.resolve(&core, grant, request).await,
            RemoteRequest::Stop(target) => stop(&core, target).await,
            RemoteRequest::ConversationHandoffPreview(target) => {
                let reply = core
                    .remote_project_operation(
                        "project.conversation.handoff.preview",
                        target_params(&target),
                    )
                    .await
                    .map_err(core_error)?;
                let receipt: peer_client_core::HandoffPreviewReceipt = core_reply(reply)?;
                if receipt.pack.as_ref().is_some_and(|pack| {
                    serde_json::to_vec(pack).is_ok_and(|raw| {
                        raw.len() > peer_protocol::runtime_harness::MAX_HANDOFF_PACK_BYTES
                    })
                }) {
                    return Err(Code::CoreRejected.into());
                }
                Ok(RemoteResponse::HandoffPreview(receipt))
            }
            RemoteRequest::ConversationHandoffCommit(HandoffCommit {
                target,
                source_revision,
                target_revision,
                operation_id,
            }) => {
                let mut params = target_params(&target);
                params["sourceRevision"] = json!(source_revision);
                params["targetRevision"] = json!(target_revision);
                params["operationId"] = json!(operation_id);
                let reply = core
                    .remote_project_operation("project.conversation.handoff.commit", params)
                    .await
                    .map_err(core_error)?;
                Ok(RemoteResponse::HandoffCommit(core_reply(reply)?))
            }
            RemoteRequest::ReleaseRuntimePool { instance_id } => {
                let params = instance_id
                    .map_or_else(|| json!({"all": true}), |id| json!({"instanceId": id}));
                let reply =
                    crate::runtime_rpc::pool(&core.context_for_client(0), "release", params)
                        .await
                        .map_err(core_error)?;
                Ok(RemoteResponse::RuntimeReleased(core_reply(reply)?))
            }
            RemoteRequest::ListPairedDevices => {
                let response = self.devices()?;
                Ok(RemoteResponse::PairedDevices(parse(
                    response["devices"].clone(),
                )?))
            }
            RemoteRequest::RevokePairedDevice { device_id } => {
                let input = RevokeDevice { device_id };
                let changed = self.revoke_local(&input)?;
                self.wake.notify_one();
                let receipt = self.revoke_receipt(&input, changed)?;
                Ok(RemoteResponse::DeviceRevocation(parse(receipt)?))
            }
            RemoteRequest::RegisterPushSubscription(subscription) => {
                validate_subscription(&subscription)?;
                Ok(RemoteResponse::PushSubscriptionChanged {
                    changed: self.set_push(grant, Some(subscription))?,
                })
            }
            RemoteRequest::UnregisterPushSubscription => {
                Ok(RemoteResponse::PushSubscriptionChanged {
                    changed: self.set_push(grant, None)?,
                })
            }
            RemoteRequest::PullPushEnvelopes { since_event_seq } => {
                let registration = self
                    .store
                    .read()?
                    .devices
                    .iter()
                    .find(|device| {
                        device.grant.id() == grant.id() && device.push_subscription.is_some()
                    })
                    .and_then(|device| device.push_registration)
                    .ok_or_else(|| Rejection::from(Code::Denied))?;
                Ok(RemoteResponse::PushEnvelopes(
                    self.push_envelopes(registration, since_event_seq).await?,
                ))
            }
        }
    }

    async fn send_message(
        &self,
        core: &Arc<CoreEngine>,
        grant: &DeviceGrant,
        message: SendMessage,
    ) -> Result<RemoteResponse> {
        if message.client_mutation_id.is_nil()
            || !is_valid_workspace_id(&message.workspace_id)
            || message
                .conversation_id
                .as_deref()
                .is_some_and(|id| !is_valid_workspace_id(id))
            || message.text.trim().is_empty()
            || message.text.len() > 256 * 1024
        {
            return Err(Code::InvalidInput.into());
        }
        let id = message.client_mutation_id;
        let input_id = input_id(grant, id);
        let fingerprint: [u8; 32] =
            Sha256::digest(serde_json::to_vec(&message).map_err(|_| Error::Invalid)?).into();
        self.update_device(grant, |device| {
            if let Some(old) = device.mutations.get(&id) {
                return if old.fingerprint == fingerprint {
                    Ok(())
                } else {
                    Err(Error::Conflict)
                };
            }
            if device.mutations.len() >= 4096 {
                return Err(Error::Conflict);
            }
            device.mutations.insert(
                id,
                super::store::MutationBinding {
                    workspace: message.workspace_id.clone(),
                    fingerprint,
                },
            );
            Ok(())
        })?;
        let mut params = json!({
            "workspaceId":message.workspace_id,
            "conversationId":message.conversation_id,
            "inputId":input_id,
            "surface":"remote",
            "text":message.text,
        });
        if let Some(engine) = message.engine {
            params["runtimeOverride"] = json!(RuntimeBinding {
                kind: engine.kind,
                instance_id: Some(engine.instance_id),
                model: engine.model,
                effort: engine.effort,
                ..Default::default()
            });
        }
        let result = core
            .remote_project_operation(peer_contract::registry::PROJECT_BOT_SUBMIT_INPUT, params)
            .await
            .map_err(core_error)?;
        if result["ok"] == true
            && result["input"]["inputId"] == input_id
            && result["input"]["text"].as_str() == Some(message.text.trim())
        {
            return Ok(acknowledged(grant, id));
        }
        Err(if result["ok"] == true {
            Code::Conflict.into()
        } else {
            core_rejected(&result)
        })
    }

    async fn resolve(
        &self,
        core: &Arc<CoreEngine>,
        grant: &DeviceGrant,
        request: ResolveApproval,
    ) -> Result<RemoteResponse> {
        if request.approval_revision.len() != 64 || request.approval_ticket_id.len() > 128 {
            return Err(Code::InvalidInput.into());
        }
        let ctx = core.context_for_client(0);
        let search = ctx.clone();
        let ticket_id = request.approval_ticket_id.clone();
        let workspace = tokio::task::spawn_blocking(move || {
            let store = peer_store::ApprovalStore::new(&search.config.data_home);
            search
                .project_host
                .host()
                .profiles()
                .list_workspace_ids()
                .into_iter()
                .find(|workspace| {
                    store
                        .find_project_approval(workspace, &ticket_id)
                        .is_ok_and(|row| row.is_some())
                })
        })
        .await
        .map_err(|_| Rejection::from(Code::HostUnreachable))?
        .ok_or_else(|| Rejection::from(Code::NotFound))?;
        let decision = match request.decision {
            ApprovalDecision::AllowOnce => "allow_once",
            ApprovalDecision::AllowWorkspace => "allow_always",
            ApprovalDecision::Deny => "deny",
        };
        let operation = format!("remote-{}", Uuid::new_v4());
        let params = json!({
            "workspaceId":workspace, "approvalId":request.approval_ticket_id,
            "operationId":operation, "decision":decision,
        });
        let result = crate::project_bot_live::handle_remote_approval(&ctx, params, |row| {
            self.grant_active(grant).map_err(|_| "DEVICE_REVOKED")?;
            let proof = verify_approval_proof(grant, &request);
            if let Ok(nonce) = proof.as_ref()
                && self.store.read().is_ok_and(|state| {
                    state.devices.iter().any(|device| {
                        device.grant.id() == grant.id()
                            && device.approval_nonces.contains_key(nonce)
                    })
                })
            {
                return Err("BIOMETRIC_ATTESTATION_REPLAYED");
            }
            let current = approval_projection(row, self.now()).ok_or("APPROVAL_STALE_REVISION")?;
            if current.approval_revision != request.approval_revision
                || current.ticket.param_hash != request.param_hash
            {
                return Err("APPROVAL_STALE_REVISION");
            }
            if request.decision == ApprovalDecision::AllowWorkspace
                && !current.ticket.eligible_for_standing_grant
            {
                return Err("PERSISTENT_RULE_NOT_ALLOWED");
            }
            let mut nonce = None;
            if current.ticket.risk_level == RiskLevel::High
                && request.decision != ApprovalDecision::Deny
            {
                let verified = proof.map_err(|_| "BIOMETRIC_ATTESTATION_REQUIRED")?;
                let changed = self
                    .update_device(grant, |device| {
                        let now = self.now();
                        device.approval_nonces.retain(|_, expires| *expires > now);
                        if device.approval_nonces.contains_key(&verified) {
                            return Ok(false);
                        }
                        if device.approval_nonces.len() >= 4096 {
                            return Err(Error::Conflict);
                        }
                        device
                            .approval_nonces
                            .insert(verified, current.ticket.expires_at_ms);
                        Ok(true)
                    })
                    .map_err(|error| match error {
                        Error::Revoked => "DEVICE_REVOKED",
                        _ => "REMOTE_APPROVAL_UNAVAILABLE",
                    })?;
                if !changed {
                    return Err("BIOMETRIC_ATTESTATION_REPLAYED");
                }
                nonce = Some(verified);
            }
            Ok(json!({
                "deviceId":grant.device_id(),
                "approvalRevision":current.approval_revision,
                "biometricNonce":nonce,
            }))
        })
        .await
        .map_err(core_error)?;
        let expected = if request.decision == ApprovalDecision::Deny {
            "denied"
        } else {
            "approved"
        };
        if result["ok"] != true {
            return Err(core_rejected(&result));
        }
        if result["decisionPending"] == true || result["approval"]["state"] != expected {
            return Err(Code::OutcomeUnknown.into());
        }
        let at = result["approval"]["decidedAt"]
            .as_str()
            .and_then(peer_project_agent::parse_iso_ms)
            .and_then(|value| u64::try_from(value).ok())
            .ok_or_else(|| Rejection::from(Code::OutcomeUnknown))?;
        Ok(RemoteResponse::Approval(ApprovalReceipt::Resolved {
            resolved_by: grant.device_id().to_owned(),
            resolved_at_ms: at,
        }))
    }

    fn set_push(
        &self,
        grant: &DeviceGrant,
        subscription: Option<PushSubscription>,
    ) -> Result<bool> {
        let changed = self.update_device(grant, |device| {
            let changed = device.push_subscription != subscription;
            if changed {
                device.push_registration = subscription.as_ref().map(|_| Uuid::new_v4());
                device.push_subscription = subscription;
            }
            Ok(changed)
        })?;
        self.wake.notify_one();
        Ok(changed)
    }

    fn update_device<T>(
        &self,
        grant: &DeviceGrant,
        edit: impl FnOnce(&mut super::store::Device) -> peer_client_core::Result<T>,
    ) -> peer_client_core::Result<T> {
        self.store.update(|state| {
            if !state.config.enabled {
                return Err(Error::Revoked);
            }
            let device = state
                .devices
                .iter_mut()
                .find(|device| device.grant.id() == grant.id())
                .ok_or(Error::Revoked)?;
            edit(device)
        })
    }
}

fn validate_subscription(subscription: &PushSubscription) -> Result<()> {
    let token = subscription.device_push_token.as_bytes();
    if token.is_empty() || token.len() > 512 || !token.iter().all(u8::is_ascii_graphic) {
        return Err(Code::InvalidInput.into());
    }
    Ok(())
}

fn input_id(grant: &DeviceGrant, id: Uuid) -> String {
    format!("mobile-{}-{id}", grant.id())
}

fn acknowledged(grant: &DeviceGrant, id: Uuid) -> RemoteResponse {
    RemoteResponse::Dispatch(DispatchReceipt::Acknowledged {
        attempt_id: input_id(grant, id),
    })
}

fn target_params(target: &HandoffTarget) -> Value {
    json!({
        "workspaceId":target.workspace_id,
        "sourceConversationId":target.source_conversation_id,
        "targetInstanceId":target.target_instance_id,
        "targetModel":target.target_model,
        "targetEffort":target.target_effort,
    })
}

fn parse<T: DeserializeOwned>(value: Value) -> Result<T> {
    serde_json::from_value(value).map_err(|_| Code::CoreRejected.into())
}

fn core_reply<T: DeserializeOwned>(value: Value) -> Result<T> {
    if value["ok"] == false {
        return Err(core_rejected(&value));
    }
    parse(value)
}

fn core_error(error: RpcError) -> Rejection {
    error
        .data
        .as_ref()
        .map_or_else(|| Code::CoreRejected.into(), core_rejected)
}

fn core_rejected(reply: &Value) -> Rejection {
    let host_code = reply["code"].as_str().map(str::to_owned);
    let code = match host_code.as_deref() {
        Some("CONVERSATION_RUNTIME_LOCKED") => Code::ConversationRuntimeLocked,
        Some("APPROVAL_STALE_REVISION" | "REVISION_CONFLICT" | "APPROVAL_NOT_LIVE") => {
            Code::ApprovalStaleRevision
        }
        Some("BIOMETRIC_ATTESTATION_REQUIRED") => Code::BiometricAttestationRequired,
        Some("BIOMETRIC_ATTESTATION_REPLAYED") => Code::BiometricAttestationReplayed,
        Some("DEVICE_REVOKED") => Code::DeviceRevoked,
        Some("NOT_FOUND") => Code::NotFound,
        Some("INVALID_INPUT") => Code::InvalidInput,
        Some("INPUT_QUEUE_UNAVAILABLE" | "APPROVAL_COMMIT_PENDING") => Code::OutcomeUnknown,
        _ => Code::CoreRejected,
    };
    Rejection {
        code,
        host_code,
        locked_instance_id: reply["lockedInstanceId"].as_str().map(str::to_owned),
        locked_kind: serde_json::from_value(reply["lockedKind"].clone()).ok(),
    }
}

async fn stop(core: &Arc<CoreEngine>, target: StopTarget) -> Result<RemoteResponse> {
    if target.request_id.is_nil() || target.run_id.is_empty() || target.attempt_id.is_empty() {
        return Err(Code::InvalidInput.into());
    }
    let ctx = core.context_for_client(0);
    let host = ctx.project_host.host();
    let active = || {
        host.profiles()
            .list_workspace_ids()
            .into_iter()
            .find_map(|workspace| {
                let row = host.runner().activity_for(&workspace)?;
                (row.finished_at.is_none()
                    && row.turn_id == target.attempt_id
                    && row.work_id.as_deref().unwrap_or(&row.turn_id) == target.run_id)
                    .then_some(row)
            })
    };
    let stop_run = async {
        let Some(active) = active() else {
            let lookup_home = ctx.config.data_home.clone();
            let session = target.run_id.clone();
            let lookup = tokio::task::spawn_blocking(move || {
                peer_project_agent::get_session_projected(&lookup_home, &session, None)
            });
            let session = tokio::time::timeout(Duration::from_millis(150), lookup)
                .await
                .map_err(|_| Rejection::from(Code::OutcomeUnknown))?
                .map_err(|_| Rejection::from(Code::HostUnreachable))?
                .ok_or_else(|| Rejection::from(Code::NotFound))?;
            if session["runtimeIdentity"]["attemptId"] != target.attempt_id
                || session["sessionId"] != target.run_id
                || session["code"].is_string()
            {
                return Err(Code::Conflict.into());
            }
            let reply = crate::project_bot_live::handle_cancel_session(
                &ctx,
                json!({
                    "workspaceId":session["workspaceId"], "sessionId":target.run_id,
                    "reason":"user_cancel",
                }),
            )
            .map_err(core_error)?;
            if reply["ok"] != true {
                return Err(core_rejected(&reply));
            }
            // Worker's cancel transaction acknowledges the request. Its
            // process tree settlement follows the existing reconciliation path.
            return Ok(None);
        };
        let result = crate::project_bot_live::handle_stop_response(
            &ctx,
            json!({
                "workspaceId":active.workspace_id, "turnId":active.turn_id,
            }),
        )
        .map_err(core_error)?;
        if result["ok"] != true {
            return Err(core_rejected(&result));
        }
        Ok(Some(active.conversation_id))
    };
    let (run, computer) = tokio::join!(stop_run, core.remote_computer_use_stop());
    let direct = run?;
    let computer_stopped = computer.is_ok_and(|reply| reply["quiesced"] == true);
    let stopped = if let Some(conversation) = direct.filter(|_| computer_stopped) {
        let home = ctx.config.data_home.clone();
        let attempt_id = target.attempt_id.clone();
        // The phase is published by the turn that stop just cancelled. Reading
        // it on this async worker can stall that publication for the whole
        // confirmation window, so the read waits on the blocking pool.
        tokio::task::spawn_blocking(move || confirm_direct_stop(&home, &conversation, &attempt_id))
            .await
            .unwrap_or(false)
    } else {
        false
    };
    let request_id = target.request_id;
    Ok(RemoteResponse::Stop(if stopped {
        StopReceipt::Stopped { request_id }
    } else {
        StopReceipt::Requested { request_id }
    }))
}

fn confirm_direct_stop(home: &std::path::Path, conversation: &str, attempt_id: &str) -> bool {
    let Ok(kernel) = peer_store::matter::v10::MatterKernelV10::open_live(home) else {
        return false;
    };
    let deadline = std::time::Instant::now() + Duration::from_millis(300);
    loop {
        match kernel.foreground_stopped(conversation, attempt_id) {
            Ok(true) => return true,
            Err(_) => return false,
            Ok(false) => {}
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

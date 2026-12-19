use super::{ProviderCheckpoint, RunTurnOptions, turn_trace_path};
use crate::{ProjectError, atomic_write, now_iso};
use peer_runtime::{
    CancellationToken,
    conversation_host::{DirectTurnRecovery, NativeConversationRuntime},
    model::NativeModel,
    session_host::{LocalPermissionDecision, PermissionInput},
};
use peer_store::ConversationStore;
use serde_json::{Value, json};
use std::{
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, Mutex},
};

pub(super) struct ApprovalContinuation {
    pub path: PathBuf,
    pub call_id: String,
    pub checkpoint: Option<ProviderCheckpoint>,
    pub native_id: String,
    pub active_packs: Vec<String>,
    pub requested_mounts: Vec<String>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SavedApproval {
    schema_version: u8,
    approval: Value,
    prepared_message_id: String,
    pub(super) provider_checkpoint: ProviderCheckpoint,
    pub(super) native_id: String,
    pub(super) active_packs: Vec<String>,
    pub(super) requested_mounts: Vec<String>,
}

pub(super) enum InterruptedTurn {
    Settled(String),
    Reissue(Box<(DirectTurnRecovery, SavedApproval)>),
}

/// External tools must keep the slot while the protocol request is in flight.
pub(super) struct ExternalPermissionPort {
    pub logical: super::logical::LogicalTurn,
    pub port: Box<dyn PermissionInput>,
}
impl PermissionInput for ExternalPermissionPort {
    fn decide<'a>(
        &'a mut self,
        prompt: Value,
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = LocalPermissionDecision> + 'a>> {
        Box::pin(async move {
            use LocalPermissionDecision::*;
            let row = prompt["approval"].clone();
            if cancel.is_cancelled() || self.logical.external_permission(&row, None).is_err() {
                return Cancel;
            }
            let decision = self.port.decide(prompt, cancel).await;
            let allowed = match decision {
                Approve | ApproveSession | ApprovePersistent => true,
                Deny => false,
                _ => return Cancel,
            };
            if cancel.is_cancelled()
                || self
                    .logical
                    .external_permission(&row, Some(allowed))
                    .is_err()
            {
                return Cancel;
            }
            decision
        })
    }
    fn resume_after_decision(&mut self) -> Pin<Box<dyn Future<Output = ()> + '_>> {
        self.port.resume_after_decision()
    }
}

pub(super) struct ContinuationPermission {
    pub logical: Option<super::logical::LogicalTurn>,
    pub port: Box<dyn PermissionInput>,
    pub pending: Arc<Mutex<Option<ApprovalContinuation>>>,
}

impl PermissionInput for ContinuationPermission {
    fn decide<'a>(
        &'a mut self,
        prompt: Value,
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = LocalPermissionDecision> + 'a>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return LocalPermissionDecision::Cancel;
            }
            if !self.save(&prompt) {
                return LocalPermissionDecision::Unavailable;
            }
            let Some(turn) = self.logical.as_ref().filter(|t| !t.input_ref.is_empty()) else {
                return self.port.decide(prompt, cancel).await;
            };
            let approval = prompt["approval"].clone();
            if prompt["secondaryRead"] == true {
                if turn.secondary_read(&approval, None).is_err() {
                    return LocalPermissionDecision::Unavailable;
                }
                let decision = self.port.decide(prompt, cancel).await;
                let allowed = matches!(decision, LocalPermissionDecision::Approve);
                if turn.secondary_read(&approval, Some(allowed)).is_err() {
                    return LocalPermissionDecision::Cancel;
                }
                return if allowed {
                    decision
                } else {
                    LocalPermissionDecision::Deny
                };
            }
            if turn.park(&approval).is_err() {
                return LocalPermissionDecision::Unavailable;
            }
            let decision = self.port.decide(prompt, cancel).await;
            loop {
                match turn.resume(&approval) {
                    Ok(true) => return decision,
                    Ok(false) if !cancel.is_cancelled() => {
                        tokio::time::sleep(std::time::Duration::from_millis(50)).await
                    }
                    _ => return LocalPermissionDecision::Cancel,
                }
            }
        })
    }

    fn resume_after_decision(&mut self) -> Pin<Box<dyn Future<Output = ()> + '_>> {
        self.port.resume_after_decision()
    }
}

impl ContinuationPermission {
    fn save(&self, prompt: &Value) -> bool {
        let Ok(guard) = self.pending.lock() else {
            return false;
        };
        let Some(pending) = guard.as_ref().filter(|pending| {
            prompt["toolCallId"] == pending.call_id
                && peer_store::ApprovalStore::is_project_turn(&prompt["approval"])
        }) else {
            return false;
        };
        let receipt = json!({
            "schemaVersion":1,
            "approval": prompt["approval"],
            "preparedMessageId": prompt["preparedMessageId"],
            "providerCheckpoint": pending.checkpoint,
            "nativeId": pending.native_id,
            "activePacks": pending.active_packs,
            "requestedMounts": pending.requested_mounts,
        });
        let Ok(bytes) = serde_json::to_vec(&receipt) else {
            return false;
        };
        if bytes.len() as u64 > super::provider_checkpoint::MAX_BYTES {
            return false;
        }
        if let Some(t) = &self.logical {
            let Some(id) = prompt["approval"]["approvalId"].as_str() else {
                return false;
            };
            return t.private(&json!({"id":format!("approval:{id}"),"kind":"execution_progress","turnId":t.turn,"continuation":receipt})).is_ok();
        }
        atomic_write(&pending.path, &bytes).is_ok()
    }
}

pub(super) fn continuation_path(home: &Path, workspace: &str, turn: &str) -> Option<PathBuf> {
    turn_trace_path(home, workspace, turn).map(|path| path.with_extension("approval.json"))
}

pub(super) fn intake_id(turn: &str) -> String {
    format!("direct-intake-{turn}")
}

pub(super) fn record_intake(
    store: &ConversationStore,
    opts: &RunTurnOptions<'_>,
    turn: &str,
    intake_digest: &str,
    matter_context: Option<&Value>,
    runtime: &peer_protocol::runtime_harness::RuntimeFrozenIdentity,
) -> Result<(), ProjectError> {
    let at = now_iso();
    super::logical::record(
        store,
        opts.conversation_id,
        &json!({
            "id":intake_id(turn), "kind":"direct_tool_step",
            "role":"assistant","turnId":turn,"content":"",
            "directIntakeDigest":intake_digest,"createdAt":at,"runtimeIdentity":runtime,
            "matterBriefRevision":matter_context.and_then(|value| value["briefRevision"].as_u64()),
            "matterReopenedAt":matter_context.map(|value| &value["reopenedAt"]),
        }),
        &at,
        None,
    )?;
    Ok(())
}

/// Recover the prior owner before creating another journal. The absence of an
/// outcome never authorizes replay of an interrupted input.
pub(super) struct RecoveryContext<'a> {
    pub intake_digest: &'a str,
    pub host_epoch: &'a str,
    pub home: &'a Path,
    pub model: &'a NativeModel,
    pub anchors: &'a [String],
    pub events: &'a [String],
}

pub(super) fn surrendered(
    session: &peer_store::matter::v10::ForegroundSession,
    runtime: &NativeConversationRuntime,
    opts: &RunTurnOptions<'_>,
    model: &NativeModel,
    anchors: &[String],
    host_epoch: &str,
) -> Result<Option<InterruptedTurn>, ProjectError> {
    let Some((_, _, record)) = session.surrendered()? else {
        return Ok(None);
    };
    let denied = || ProjectError::code("project_reissue_scope_changed");
    let saved: SavedApproval =
        serde_json::from_value(record["continuation"].clone()).map_err(|_| denied())?;
    if saved.schema_version != 1
        || opts.user_inputs.iter().any(|i| i.surface == "remote")
        || !saved
            .provider_checkpoint
            .matches(model, opts.conversation_id, anchors)
        || !saved.provider_checkpoint.wake_event_ids.is_empty()
        || saved.native_id.is_empty()
        || saved.native_id.len() > 512
        || saved.provider_checkpoint.has_call_id(&saved.native_id)
        || (!saved.provider_checkpoint.messages.is_empty()
            && saved.provider_checkpoint.canonical_messages().is_none())
    {
        return Err(denied());
    }
    let proof = runtime
        .inspect_surrendered_approval(opts.workspace_id, host_epoch)
        .map_err(|_| denied())?;
    Ok(Some(InterruptedTurn::Reissue(Box::new((proof, saved)))))
}

pub(super) async fn observe_previous(
    store: &ConversationStore,
    runtime: &NativeConversationRuntime,
    opts: &RunTurnOptions<'_>,
    context: RecoveryContext<'_>,
    cancel: &CancellationToken,
) -> Result<Option<InterruptedTurn>, ProjectError> {
    let Some(previous) = store.read_conversation_execution(opts.conversation_id)? else {
        return Ok(None);
    };
    if previous.attribution["workspaceId"] != opts.workspace_id
        || !matches!(previous.attribution["role"].as_str(), Some("project_agent"))
    {
        return Err(ProjectError::code("conversation_scope_changed"));
    }
    let previous = if previous.permits_new_run() {
        previous
    } else {
        let recovered = runtime.recover(opts.conversation_id, cancel).await?;
        if !recovered.permits_new_run() {
            return Err(ProjectError::code("project_turn_reconciliation_required"));
        }
        recovered
    };
    let turn = &previous.identity.stream_id;
    let recorded = |id| store.read_committed_message(opts.conversation_id, id);
    let intake_message_id = intake_id(turn);
    let intake = recorded(&intake_message_id)?;
    if intake
        .history
        .messages
        .iter()
        .any(|row| row["directIntakeDigest"] == context.intake_digest)
        && !recorded(turn)?
            .history
            .messages
            .iter()
            .any(|row| row["kind"] == "agent_turn")
    {
        let reissue = if opts
            .user_inputs
            .iter()
            .any(|input| input.surface == "remote")
        {
            None
        } else {
            continuation_path(context.home, opts.workspace_id, turn)
                .and_then(|path| read_continuation(&path))
        };
        if let Some(saved) = reissue
            && let Some(approval_id) = saved.approval["approvalId"].as_str()
            && saved.provider_checkpoint.matches(
                context.model,
                opts.conversation_id,
                context.anchors,
            )
            && saved.provider_checkpoint.wake_event_ids == context.events
            && !saved.native_id.is_empty()
            && saved.native_id.len() <= 512
            && !saved.provider_checkpoint.has_call_id(&saved.native_id)
            && let Some(proof) = runtime.inspect_direct_reissue(
                &previous,
                opts.workspace_id,
                context.host_epoch,
                approval_id,
                &saved.prepared_message_id,
            )?
        {
            return Ok(Some(InterruptedTurn::Reissue(Box::new((proof, saved)))));
        }
        Ok(Some(InterruptedTurn::Settled(turn.clone())))
    } else {
        Ok(None)
    }
}

fn read_continuation(path: &Path) -> Option<SavedApproval> {
    use std::io::Read;
    let file = std::fs::File::open(path).ok()?;
    let metadata = file.metadata().ok()?;
    let limit = super::provider_checkpoint::MAX_BYTES;
    if !metadata.is_file() || metadata.len() > limit {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).ok()?;
    let saved: SavedApproval = serde_json::from_slice(&bytes).ok()?;
    (saved.schema_version == 1
        && bytes.len() as u64 <= limit
        && (saved.provider_checkpoint.messages.is_empty()
            || saved.provider_checkpoint.canonical_messages().is_some()))
    .then_some(saved)
}

pub(super) fn commit_interruption_receipt(
    store: &ConversationStore,
    opts: &RunTurnOptions<'_>,
    turn_id: &str,
    anchors: &[String],
) -> Result<String, ProjectError> {
    let at = now_iso();
    let reply_id = format!("{turn_id}-reconciled");
    store.append_message_idempotent(
        opts.conversation_id,
        &json!({
            "id":reply_id, "role":"assistant", "kind":"agent_reply",
            "turnId":turn_id, "replyTo":anchors, "createdAt":at,
            "content":"上次处理已中断。执行记录已保留，需核对已有结果后再继续。",
        }),
        &at,
        None,
    )?;
    store.append_message_idempotent(
        opts.conversation_id,
        &json!({
            "id":turn_id, "role":"assistant", "kind":"agent_turn", "turnKind":"user",
            "turnId":turn_id, "replyTo":anchors, "content":"", "createdAt":at,
            "meta":{"diagnosticTiming":{"outcome":"done"}},
        }),
        &at,
        None,
    )?;
    Ok(reply_id)
}

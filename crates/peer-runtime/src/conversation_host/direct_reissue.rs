//! Restart eligibility comes from the old execution journal and its recovered
//! prepared intent. The old approval is a binding, never a dispatch grant.
use super::*;
use peer_protocol::{ConversationDispatchPhase, ConversationPendingTool};
use peer_store::ApprovalStore;
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};

pub struct DirectTurnRecovery {
    pub(super) stopped: ConversationExecution,
    pub(super) pending: ConversationPendingTool,
    pub(super) scope: Value,
    pub(super) expires_at: OffsetDateTime,
    call: ModelToolCall,
}

impl DirectTurnRecovery {
    pub fn turn_id(&self) -> &str {
        &self.stopped.identity.stream_id
    }

    pub fn call(&self) -> (&str, &ModelToolCall) {
        (&self.pending.tool_call_id, &self.call)
    }
}

impl NativeConversationRuntime {
    /// An explicit handoff revokes the prior writer at the prepared boundary.
    /// The private slot, not caller-provided tool data, is the source of intent.
    pub fn inspect_surrendered_approval(
        &self,
        workspace: &str,
        epoch: &str,
    ) -> Result<DirectTurnRecovery, HostError> {
        let denied = || HostError("project_reissue_scope_changed");
        let (prior, row, record) = self
            .foreground
            .as_ref()
            .ok_or_else(denied)?
            .surrendered()?
            .ok_or_else(denied)?;
        let [pending] = prior.pending_tools.as_slice() else {
            return Err(denied());
        };
        let binding = pending.admission.as_ref().ok_or_else(denied)?;
        let saved = &record["continuation"];
        let approval = &saved["approval"];
        if prior.owner.host_id == epoch
            || prior.attribution["workspaceId"] != workspace
            || !prior.handles.is_empty()
            || pending.phase != ConversationDispatchPhase::Prepared
            || pending.native_process.is_some()
            || binding.host_epoch != prior.owner.host_id
            || binding.workspace_id != workspace
            || !ApprovalStore::is_project_turn(approval)
            || approval["conversationId"] != prior.identity.conversation_id
            || approval["turnId"] != prior.identity.stream_id
            || approval["toolCallId"] != pending.tool_call_id
            || approval["capabilityId"] != pending.capability_id
            || approval["operationArgsDigest"] != pending.args_digest
            || approval["argsDigest"] != pending.args_digest
            || approval["policyRevision"] != binding.policy_revision
            || saved["preparedMessageId"] != pending.message_id
            || row["id"] != pending.message_id
            || row["kind"] != "direct_tool_step"
        {
            return Err(denied());
        }
        let created =
            OffsetDateTime::parse(approval["createdAt"].as_str().ok_or_else(denied)?, &Rfc3339)
                .map_err(|_| denied())?;
        let expires_at = created + Duration::minutes(30);
        if !(created..expires_at).contains(&OffsetDateTime::now_utc()) {
            return Err(denied());
        }
        let step = row["segments"]
            .as_array()
            .and_then(|a| {
                a.iter()
                    .find(|s| s["toolCallId"] == pending.tool_call_id && s["result"].is_null())
            })
            .ok_or_else(denied)?;
        let arguments = step["args"].clone();
        if peer_protocol::approval_args_digest(&arguments)
            .ok()
            .as_deref()
            != Some(&pending.args_digest)
        {
            return Err(denied());
        }
        Ok(DirectTurnRecovery {
            pending: pending.clone(),
            stopped: prior,
            expires_at,
            scope: approval["approvalScope"].clone(),
            call: ModelToolCall {
                name: step["tool"].as_str().ok_or_else(denied)?.into(),
                arguments,
                native_chat: None,
            },
        })
    }

    pub fn inspect_direct_reissue(
        &self,
        stopped: &ConversationExecution,
        workspace: &str,
        host_epoch: &str,
        approval_id: &str,
        message_id: &str,
    ) -> Result<Option<DirectTurnRecovery>, HostError> {
        if !stopped.permits_new_run()
            || stopped.owner.host_id == host_epoch
            || stopped.attribution["workspaceId"] != workspace
        {
            return Ok(None);
        }
        let store = ConversationStore::new(&self.home);
        let history =
            store.read_committed_message(&stopped.identity.conversation_id, message_id)?;
        let approval = ApprovalStore::new(&self.home)
            .list(Some(workspace), None)?
            .into_iter()
            .find(|row| row["approvalId"] == approval_id);
        Ok((|| {
            let approval = approval?;
            if !ApprovalStore::is_project_turn(&approval)
                || approval["conversationId"] != stopped.identity.conversation_id
                || approval["turnId"] != stopped.identity.stream_id
                || !matches!(
                    approval["state"].as_str(),
                    Some("open" | "approved" | "stale")
                )
                || approval["state"] == "stale"
                    && !approval["decisionReason"].is_null()
                    && approval["decisionReason"] != "permission_cancelled"
            {
                return None;
            }
            let created = OffsetDateTime::parse(approval["createdAt"].as_str()?, &Rfc3339).ok()?;
            let expires_at = created + Duration::minutes(30);
            let now = OffsetDateTime::now_utc();
            if now < created || now >= expires_at {
                return None;
            }
            let row = history
                .history
                .messages
                .iter()
                .find(|row| row["id"] == message_id)?;
            let pending: ConversationPendingTool =
                serde_json::from_value(row["recoveredPreparedIntent"].clone()).ok()?;
            let binding = pending.admission.as_ref()?;
            if row["kind"] != "direct_tool_step"
                || row["streamId"] != stopped.identity.stream_id
                || pending.phase != ConversationDispatchPhase::Prepared
                || pending.native_process.is_some()
                || pending.message_id != message_id
                || approval["toolCallId"] != pending.tool_call_id
                || approval["capabilityId"] != pending.capability_id
                || approval["operationArgsDigest"] != pending.args_digest
                || approval["argsDigest"] != pending.args_digest
                || binding.host_epoch != stopped.owner.host_id
                || binding.workspace_id != workspace
                || approval["policyRevision"] != binding.policy_revision
            {
                return None;
            }
            let segment = row["segments"].as_array()?.iter().find(|segment| {
                segment["toolCallId"] == pending.tool_call_id
                    && peer_protocol::retired_tool_dispatch(&segment["result"])
                        == Some(pending.dispatch_id.as_str())
            })?;
            let arguments = segment["args"].clone();
            if peer_protocol::approval_args_digest(&arguments).ok()? != pending.args_digest {
                return None;
            }
            Some(DirectTurnRecovery {
                stopped: stopped.clone(),
                pending,
                scope: approval["approvalScope"].clone(),
                expires_at,
                call: ModelToolCall {
                    name: segment["tool"].as_str()?.into(),
                    arguments,
                    native_chat: None,
                },
            })
        })())
    }
}

impl DirectTurnRecovery {
    pub(super) fn verify_intent(
        &self,
        call: &str,
        capability: &str,
        args: &Value,
        scopes: &[peer_protocol::ExecutionResourceScope],
        current: Option<peer_protocol::ConversationToolAdmission>,
    ) -> Result<(), HostError> {
        let prior = self
            .pending
            .admission
            .as_ref()
            .ok_or(HostError("project_reissue_scope_changed"))?;
        let Some(mut current) = current else {
            return Err(HostError("project_reissue_scope_changed"));
        };
        if current.host_epoch == prior.host_epoch {
            return Err(HostError("project_reissue_scope_changed"));
        }
        current.host_epoch.clone_from(&prior.host_epoch);
        if &current != prior
            || call != self.pending.tool_call_id
            || capability != self.pending.capability_id
            || peer_protocol::approval_args_digest(args).ok().as_deref()
                != Some(&self.pending.args_digest)
            || json!(scopes) != json!(self.pending.declared_scopes)
            || OffsetDateTime::now_utc() >= self.expires_at
        {
            return Err(HostError("project_reissue_scope_changed"));
        }
        Ok(())
    }
}

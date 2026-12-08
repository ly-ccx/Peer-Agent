//! Queue external requests to the current turn's governed tool executor.
//! The HTTP tasks never execute a host effect or hold a permission grant.
use super::{
    ControlAuditEvent, ControlCall, ControlError, ControlResult, ControlTool, McpScopeSpec,
    MemoryMatch, PeerControlHost,
};
use crate::{CancellationToken, conversation_host::DirectTurnToolExecutor, model::ModelToolCall};
use serde_json::json;
use tokio::sync::{Mutex, mpsc, oneshot};

pub fn project_control_capabilities(scope: &McpScopeSpec) -> Vec<String> {
    scope
        .allowed_tools
        .iter()
        .filter_map(|tool| match tool {
            ControlTool::WorkspaceRead => Some("local.peer_control.workspace_read"),
            ControlTool::MemoryRead => Some("local.peer_control.memory_read"),
            ControlTool::MemoryPropose => Some("local.peer_control.memory_propose"),
            ControlTool::MatterUpdate => Some("local.peer_control.matter_progress"),
            ControlTool::MatterRead => Some("local.peer_control.matter_read"),
            ControlTool::MatterPost => Some("local.peer_control.matter_post"),
            ControlTool::MatterSubmit => Some("local.peer_control.matter_submit"),
            _ => None,
        })
        .map(str::to_owned)
        .collect()
}

pub struct ControlBroker {
    sender: mpsc::Sender<Request>,
    received: Mutex<mpsc::Receiver<Request>>,
}

struct Request {
    call: ControlCall,
    cancel: CancellationToken,
    reply: oneshot::Sender<Result<ControlResult, ControlError>>,
}

impl Default for ControlBroker {
    fn default() -> Self {
        let (sender, received) = mpsc::channel(8);
        Self {
            sender,
            received: Mutex::new(received),
        }
    }
}

#[async_trait::async_trait]
impl PeerControlHost for ControlBroker {
    async fn dispatch(
        &self,
        _: &McpScopeSpec,
        call: ControlCall,
        cancel: &CancellationToken,
    ) -> Result<ControlResult, ControlError> {
        let (reply, answer) = oneshot::channel();
        self.sender
            .try_send(Request {
                call,
                reply,
                cancel: cancel.clone(),
            })
            .map_err(|_| ControlError::HostUnavailable)?;
        answer.await.map_err(|_| ControlError::HostUnavailable)?
    }

    fn audit(&self, _: ControlAuditEvent<'_>) {}
}

impl ControlBroker {
    pub(crate) async fn drive<T>(
        &self,
        tools: &mut DirectTurnToolExecutor<'_>,
        engine: impl Future<Output = T>,
    ) -> T {
        let mut queue = self.received.lock().await;
        tokio::pin!(engine);
        loop {
            tokio::select! {
                biased;
                result = &mut engine => return result,
                Some(request) = queue.recv() => {
                    let result = Box::pin(request.execute(tools)).await;
                    let _ = request.reply.send(result);
                }
            }
        }
    }
}

impl Request {
    async fn execute(
        &self,
        tools: &mut DirectTurnToolExecutor<'_>,
    ) -> Result<ControlResult, ControlError> {
        if self.cancel.is_cancelled() || self.reply.is_closed() {
            return Err(ControlError::ScopeRevoked);
        }
        let (name, arguments) = match &self.call {
            ControlCall::WorkspaceRead { path } => {
                ("peer_control_workspace_read", json!({"path":path}))
            }
            ControlCall::MemoryRead { query, .. } => {
                ("peer_control_memory_read", json!({"query":query}))
            }
            ControlCall::MemoryProposal {
                candidate, source, ..
            } => (
                "peer_control_memory_propose",
                json!({"candidate":candidate,"source":source}),
            ),
            ControlCall::MatterProgress {
                matter_id,
                summary,
                candidate_links,
            } => (
                "peer_control_matter_progress",
                json!({"matterId":matter_id,"summary":summary,"candidateLinks":candidate_links}),
            ),
            ControlCall::MatterRead {
                matter_id,
                run_id,
                after_seq,
                limit,
            } => (
                "peer_control_matter_read",
                json!({"matterId":matter_id,"runId":run_id,"afterSeq":after_seq,"limit":limit}),
            ),
            ControlCall::MatterPost {
                matter_id,
                run_id,
                kind,
                body,
                operation_id,
            } => (
                "peer_control_matter_post",
                json!({"matterId":matter_id,"runId":run_id,"kind":kind,"body":body,"operationId":operation_id}),
            ),
            ControlCall::MatterSubmit {
                matter_id,
                run_id,
                short_summary,
                report_body,
                operation_id,
            } => (
                "peer_control_matter_submit",
                json!({"matterId":matter_id,"runId":run_id,"shortSummary":short_summary,"reportBody":report_body,"operationId":operation_id}),
            ),
            _ => return Err(ControlError::ToolNotAllowed),
        };
        let id = format!("mcp-{}", uuid::Uuid::new_v4());
        let result = Box::pin(tools.execute_with_id(
            id,
            ModelToolCall {
                name: name.into(),
                arguments,
                native_chat: None,
            },
        ))
        .await
        .map_err(|_| ControlError::HostUnavailable)?;
        match result.result["status"].as_str() {
            Some("success") => {}
            Some("denied") => return Err(ControlError::HostDenied),
            _ => return Err(ControlError::HostUnavailable),
        }
        let output = &result.result["output"];
        match &self.call {
            ControlCall::MemoryRead { scope, .. } => {
                let records = output["items"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|value| {
                        Some(MemoryMatch {
                            scope: scope.clone(),
                            id: value["id"].as_str()?.into(),
                            text: value["text"].as_str()?.into(),
                        })
                    })
                    .collect();
                Ok(ControlResult::Memory(records))
            }
            ControlCall::MemoryProposal { .. } => output["proposalId"]
                .as_str()
                .map(|id| ControlResult::PendingMemoryReview {
                    proposal_id: id.into(),
                })
                .ok_or(ControlError::HostUnavailable),
            _ => Ok(ControlResult::HostResult(
                json!({"output": output,"evidenceRef":result.evidence_ref}),
            )),
        }
    }
}

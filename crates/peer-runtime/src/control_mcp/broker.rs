//! Queue external requests to the current turn's governed tool executor.
//! The HTTP tasks never execute a host effect or hold a permission grant.
use super::{
    ControlAuditEvent, ControlCall, ControlError, ControlResult, ControlTool, McpScopeSpec,
    MemoryMatch, PeerControlHost,
};
use crate::{CancellationToken, conversation_host::DirectTurnToolExecutor, model::ModelToolCall};
use serde_json::{Value, json};
use tokio::sync::{Mutex, mpsc, oneshot};

pub(crate) fn control_model_call(
    call: &ControlCall,
) -> Result<(&'static str, Value), ControlError> {
    let domain = |scope: &peer_protocol::memory::MemoryScopeKey| {
        if scope.as_str() == "global" {
            "global"
        } else {
            "project"
        }
    };
    Ok(match call {
        ControlCall::WorkspaceRead { path } => {
            ("peer_control_workspace_read", json!({"path": path}))
        }
        ControlCall::MemoryRead { query, scope } => (
            "peer_control_memory_read",
            json!({"query": query, "domain": domain(scope)}),
        ),
        ControlCall::MemoryProposal {
            candidate,
            source,
            scope,
        } => (
            "peer_control_memory_propose",
            json!({"candidate": candidate, "source": source, "domain": domain(scope)}),
        ),
        ControlCall::MatterProgress {
            matter_id,
            summary,
            candidate_links,
        } => (
            "peer_control_matter_progress",
            json!({"matterId": matter_id, "summary": summary, "candidateLinks": candidate_links}),
        ),
        ControlCall::MatterRead {
            matter_id,
            run_id,
            after_seq,
            limit,
        } => (
            "peer_control_matter_read",
            json!({"matterId": matter_id, "runId": run_id, "afterSeq": after_seq, "limit": limit}),
        ),
        ControlCall::MatterPost {
            matter_id,
            run_id,
            kind,
            body,
            operation_id,
        } => (
            "peer_control_matter_post",
            json!({"matterId": matter_id, "runId": run_id, "kind": kind, "body": body, "operationId": operation_id}),
        ),
        ControlCall::MatterSubmit {
            matter_id,
            run_id,
            short_summary,
            report_body,
            operation_id,
        } => (
            "peer_control_matter_submit",
            json!({"matterId": matter_id, "runId": run_id, "shortSummary": short_summary, "reportBody": report_body, "operationId": operation_id}),
        ),
        ControlCall::GlobalBotsList { limit, cursor } => (
            "peer_control_global_bots_list",
            match cursor {
                Some(cursor) => json!({"limit": limit, "cursor": cursor}),
                None => json!({"limit": limit}),
            },
        ),
        ControlCall::GlobalBotInspect {
            workspace_id,
            display_name,
        } => {
            let arguments = if let Some(id) = workspace_id {
                json!({"workspaceId": id})
            } else if let Some(name) = display_name {
                json!({"displayName": name})
            } else {
                return Err(ControlError::InvalidArguments);
            };
            ("peer_control_global_bot_inspect", arguments)
        }
        ControlCall::GlobalBotCreate { arguments } => {
            ("peer_control_global_bot_create", arguments.clone())
        }
        ControlCall::InterBotMail {
            recipient_bot_id,
            idempotency_key,
            title,
            summary,
            kind,
            parent_delivery_id,
            ..
        } => {
            let mut arguments = json!({
                "recipientBotId": recipient_bot_id,
                "idempotencyKey": idempotency_key,
                "title": title,
                "summary": summary,
                "mailKind": kind,
            });
            if let Some(parent) = parent_delivery_id {
                arguments["parentDeliveryId"] = json!(parent);
            }
            ("peer_control_inter_bot_mail", arguments)
        }
        ControlCall::RoutineManage {
            operation,
            arguments,
        } => (
            "peer_control_routine_manage",
            json!({"operation": operation, "arguments": arguments}),
        ),
        ControlCall::BrowserUse { .. } => return Err(ControlError::ToolNotAllowed),
    })
}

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
            ControlTool::GlobalBotsList => Some("local.peer_control.global_bots_list"),
            ControlTool::GlobalBotInspect => Some("local.peer_control.global_bot_inspect"),
            ControlTool::GlobalBotCreate => Some("local.peer_control.global_bot_create"),
            ControlTool::InterBotMail => Some("local.peer_control.inter_bot_mail"),
            ControlTool::RoutineManage => Some("local.peer_control.routine_manage"),
            ControlTool::BrowserUse => None,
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
        let (name, arguments) = control_model_call(&self.call)?;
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

#[cfg(test)]
mod mapping {
    use super::{control_model_call, project_control_capabilities};
    use crate::control_mcp::{ControlCall, ControlTool, McpScopeSpec};
    use peer_protocol::{
        bot_bus::MailKind,
        memory::{MemoryScopeKey, MemorySourceOrigin},
        runtime_manifest::RuntimePermissionLevel,
    };
    use serde_json::json;
    use std::collections::BTreeSet;

    #[test]
    fn steward_tools_map_to_governed_capabilities_and_host_calls() {
        let scope = McpScopeSpec {
            bot_id: "bot".into(),
            workspace_id: "workspace".into(),
            run_id: "run".into(),
            attempt_id: "try".into(),
            instance_id: "engine".into(),
            matter_id: None,
            session_id: None,
            spec_path: None,
            report_target_path: None,
            allowed_tools: BTreeSet::from([
                ControlTool::GlobalBotsList,
                ControlTool::GlobalBotInspect,
                ControlTool::GlobalBotCreate,
                ControlTool::InterBotMail,
                ControlTool::RoutineManage,
                ControlTool::MemoryRead,
            ]),
            permission_tier: RuntimePermissionLevel::Ask,
            allow_global_memory: true,
            mail: None,
        };
        let names = project_control_capabilities(&scope);
        for id in [
            "local.peer_control.global_bots_list",
            "local.peer_control.global_bot_inspect",
            "local.peer_control.global_bot_create",
            "local.peer_control.inter_bot_mail",
            "local.peer_control.routine_manage",
            "local.peer_control.memory_read",
        ] {
            assert!(names.iter().any(|name| name == id), "{id}");
        }
        let (name, arguments) = control_model_call(&ControlCall::MemoryRead {
            scope: MemoryScopeKey::global(),
            query: "notes".into(),
        })
        .unwrap();
        assert_eq!(name, "peer_control_memory_read");
        assert_eq!(arguments["domain"], "global");
        let (name, arguments) = control_model_call(&ControlCall::GlobalBotsList {
            limit: 5,
            cursor: None,
        })
        .unwrap();
        assert_eq!(
            (name, arguments),
            ("peer_control_global_bots_list", json!({"limit": 5}))
        );
        let (name, arguments) = control_model_call(&ControlCall::InterBotMail {
            recipient_bot_id: "peer".into(),
            idempotency_key: "once".into(),
            title: "Hello".into(),
            summary: "Status".into(),
            kind: MailKind::Status,
            parent_delivery_id: None,
            source: MemorySourceOrigin::InterBotMail,
        })
        .unwrap();
        assert_eq!(name, "peer_control_inter_bot_mail");
        assert_eq!(arguments["mailKind"], "status");
        let (name, _) = control_model_call(&ControlCall::RoutineManage {
            operation: "list".into(),
            arguments: json!({}),
        })
        .unwrap();
        assert_eq!(name, "peer_control_routine_manage");
    }
}

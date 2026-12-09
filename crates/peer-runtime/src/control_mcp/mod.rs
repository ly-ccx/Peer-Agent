//! ADR 154 D4.4. Transport validates and narrows external requests. The Core
//! host owns admission, approval, execution, durable receipts and recovery.
mod broker;
pub use broker::{ControlBroker, project_control_capabilities};
mod tools;
mod transport;

pub use tools::{ControlCall, ControlTool, ExternalMemorySource};
pub use transport::ControlHttpMount;

use crate::{
    CancellationToken,
    gateway_bridge::loopback::{Bearer, Bucket},
};
use peer_protocol::{
    bot_bus,
    memory::{MemoryScopeKey, valid_memory_id},
    runtime_manifest::{RuntimeCategory, RuntimeManifest, RuntimePermissionLevel},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    io,
    sync::{Arc, Mutex},
    time::Duration,
};

pub struct MailScope {
    pub allowed_recipients: BTreeSet<String>,
    pub parent_delivery_id: Option<String>,
    pub hop_count: u8,
    pub max_hops: u8,
}

pub struct McpScopeSpec {
    pub bot_id: String,
    pub workspace_id: String,
    pub run_id: String,
    pub attempt_id: String,
    pub instance_id: String,
    pub matter_id: Option<String>,
    pub session_id: Option<String>,
    pub spec_path: Option<String>,
    pub report_target_path: Option<String>,
    pub allowed_tools: BTreeSet<ControlTool>,
    pub permission_tier: RuntimePermissionLevel,
    pub allow_global_memory: bool,
    pub mail: Option<MailScope>,
}

pub struct McpScopeToken {
    spec: McpScopeSpec,
    bearer: Bearer,
    revoked: CancellationToken,
}

impl McpScopeToken {
    pub fn spec(&self) -> &McpScopeSpec {
        &self.spec
    }

    pub fn is_revoked(&self) -> bool {
        self.revoked.is_cancelled()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ControlError {
    ScopeRevoked,
    ToolNotAllowed,
    InvalidArguments,
    ResourceDenied,
    MailLoop,
    MailRateLimited,
    ApprovalRequired,
    HostDenied,
    HostUnavailable,
    OutcomeUnknown,
}

impl ControlError {
    fn code(self) -> &'static str {
        match self {
            Self::ScopeRevoked => "SCOPE_REVOKED",
            Self::ToolNotAllowed => "TOOL_NOT_ALLOWED",
            Self::InvalidArguments => "INVALID_ARGUMENTS",
            Self::ResourceDenied => "RESOURCE_DENIED",
            Self::MailLoop => "BUS_LOOP_DETECTED",
            Self::MailRateLimited => "BUS_RATE_LIMITED",
            Self::ApprovalRequired => "APPROVAL_REQUIRED",
            Self::HostDenied => "HOST_DENIED",
            Self::HostUnavailable => "HOST_UNAVAILABLE",
            Self::OutcomeUnknown => "OUTCOME_UNKNOWN",
        }
    }
}

#[derive(Serialize)]
pub struct ControlAuditEvent<'a> {
    pub bot_id: &'a str,
    pub workspace_id: &'a str,
    pub run_id: &'a str,
    pub attempt_id: &'a str,
    pub tool: Option<ControlTool>,
    pub code: &'static str,
}

#[derive(Serialize)]
pub struct MemoryMatch {
    pub scope: MemoryScopeKey,
    pub id: String,
    pub text: String,
}

pub enum ControlResult {
    /// The existing memory projection returns only admitted memory records.
    Memory(Vec<MemoryMatch>),
    /// A candidate receipt from the existing memory proposal host.
    PendingMemoryReview { proposal_id: String },
    /// A redacted receipt or result from a governed Core host. It must only
    /// contain model-visible facts and must never contain Vault material.
    HostResult(Value),
}

#[async_trait::async_trait]
pub trait PeerControlHost: Send + Sync {
    /// Dispatch through the existing runtime projection and permission/Evidence
    /// path. Recheck cancellation at the host admission/commit seam. An
    /// admitted effect interrupted there retains its own settlement identity.
    /// InterBotMail uses BotMailHub recipient/routing/rate gates and preserves
    /// the host-bound parent. Browser/Routine actions use Core approvals.
    async fn dispatch(
        &self,
        scope: &McpScopeSpec,
        call: ControlCall,
        cancel: &CancellationToken,
    ) -> Result<ControlResult, ControlError>;

    fn audit(&self, event: ControlAuditEvent<'_>);
}

#[derive(Clone)]
pub struct PeerControlMcpServer {
    scope: Arc<McpScopeToken>,
    host: Arc<dyn PeerControlHost>,
    mail_rate: Arc<Mutex<Bucket>>,
}

impl PeerControlMcpServer {
    /// Only the Core launcher can mount a turn after checking the real driver's
    /// MCP injection support, permissions and resource bindings.
    pub fn mount(
        manifest: &RuntimeManifest,
        spec: McpScopeSpec,
        host: Arc<dyn PeerControlHost>,
    ) -> io::Result<Self> {
        Self::mount_scoped(manifest, spec, host, &CancellationToken::new())
    }

    pub(crate) fn mount_scoped(
        manifest: &RuntimeManifest,
        spec: McpScopeSpec,
        host: Arc<dyn PeerControlHost>,
        cancel: &CancellationToken,
    ) -> io::Result<Self> {
        if !manifest.capabilities.mcp_injection
            || manifest.category == RuntimeCategory::Builtin
            || ![
                &spec.bot_id,
                &spec.workspace_id,
                &spec.run_id,
                &spec.attempt_id,
                &spec.instance_id,
            ]
            .into_iter()
            .all(|id| valid_memory_id(id))
            || MemoryScopeKey::project(&spec.workspace_id).is_err()
            || spec
                .matter_id
                .as_ref()
                .is_some_and(|id| !valid_memory_id(id))
            || spec.mail.as_ref().is_some_and(|mail| {
                bot_bus::validate_hops(mail.hop_count, mail.max_hops).is_err()
                    || mail
                        .parent_delivery_id
                        .as_deref()
                        .is_some_and(|id| !bot_bus::valid_id(id))
                    || (mail.parent_delivery_id.is_none() && mail.hop_count != 0)
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid control MCP mount",
            ));
        }
        Ok(Self {
            scope: Arc::new(McpScopeToken {
                spec,
                bearer: Bearer::generate()?,
                revoked: cancel.child_token(),
            }),
            host,
            mail_rate: Arc::new(Mutex::new(Bucket::new(10))),
        })
    }

    pub fn scope_token(&self) -> &McpScopeToken {
        &self.scope
    }

    /// The cancellation flag is the admission boundary. It is set synchronously
    /// and wakes pending transport calls without waiting for the host.
    pub fn revoke_scope(&self, run_id: &str, attempt_id: &str) -> bool {
        if self.scope.spec.run_id != run_id || self.scope.spec.attempt_id != attempt_id {
            return false;
        }
        self.scope.revoked.cancel();
        true
    }

    fn visible(&self, tool: ControlTool) -> bool {
        let scope = &self.scope.spec;
        scope.allowed_tools.contains(&tool)
            && (matches!(
                tool,
                ControlTool::MemoryRead
                    | ControlTool::WorkspaceRead
                    | ControlTool::MatterRead
                    | ControlTool::GlobalBotsList
                    | ControlTool::GlobalBotInspect
            ) || scope.permission_tier != RuntimePermissionLevel::Readonly)
            && (!matches!(
                tool,
                ControlTool::MatterUpdate
                    | ControlTool::MatterRead
                    | ControlTool::MatterPost
                    | ControlTool::MatterSubmit
            ) || scope.matter_id.is_some())
            && (tool != ControlTool::InterBotMail || scope.mail.is_some())
    }

    pub(crate) fn visible_tools(&self) -> impl Iterator<Item = ControlTool> + '_ {
        self.scope
            .spec
            .allowed_tools
            .iter()
            .copied()
            .filter(|tool| self.visible(*tool))
    }

    fn list(&self) -> Value {
        json!({"tools": self.visible_tools()
            .map(|tool| tool.definition(&self.scope.spec)).collect::<Vec<_>>()})
    }

    fn audit(&self, tool: Option<ControlTool>, code: &'static str) {
        let scope = &self.scope.spec;
        self.host.audit(ControlAuditEvent {
            bot_id: &scope.bot_id,
            workspace_id: &scope.workspace_id,
            run_id: &scope.run_id,
            attempt_id: &scope.attempt_id,
            tool,
            code,
        });
    }

    async fn execute(&self, tool: ControlTool, args: Value) -> Result<Value, ControlError> {
        if !self.visible(tool) {
            return Err(ControlError::ToolNotAllowed);
        }
        let scope = &self.scope.spec;
        let call = tools::call(tool, scope, args)?;
        if tool == ControlTool::InterBotMail
            && !self.mail_rate.lock().expect("MCP mail rate").take(10, 20)
        {
            return Err(ControlError::MailRateLimited);
        }
        let queried_scope = match &call {
            ControlCall::MemoryRead { scope, .. } => Some(scope.clone()),
            _ => None,
        };
        let cancel = self.scope.revoked.child_token();
        let answer = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(ControlError::ScopeRevoked),
            result = tokio::time::timeout(Duration::from_secs(90), self.host.dispatch(scope, call, &cancel)) => {
                match result {
                    Ok(result) => result?,
                    Err(_) => {
                        cancel.cancel();
                        return Err(ControlError::OutcomeUnknown);
                    }
                }
            }
        };
        if cancel.is_cancelled() {
            return Err(ControlError::ScopeRevoked);
        }
        let result = match (tool, answer) {
            (ControlTool::MemoryRead, ControlResult::Memory(records)) => {
                if records
                    .iter()
                    .any(|record| Some(&record.scope) != queried_scope.as_ref())
                {
                    return Err(ControlError::ResourceDenied);
                }
                json!({"matches":records})
            }
            (ControlTool::MemoryPropose, ControlResult::PendingMemoryReview { proposal_id }) => {
                json!({"status":"pending_review","proposal_id":proposal_id})
            }
            (ControlTool::MemoryRead | ControlTool::MemoryPropose, _) => {
                return Err(ControlError::HostUnavailable);
            }
            (_, ControlResult::HostResult(result)) => result,
            _ => return Err(ControlError::HostUnavailable),
        };
        Ok(
            json!({"content":[{"type":"text","text":result.to_string()}],"structuredContent":result}),
        )
    }
}

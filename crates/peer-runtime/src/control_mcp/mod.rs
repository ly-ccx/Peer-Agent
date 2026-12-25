//! ADR 154 D4.4. Transport validates and narrows external requests. The Core
//! host owns admission, approval, execution, durable receipts and recovery.
mod broker;
pub use broker::{ControlBroker, project_control_capabilities};
mod orchestration;
mod tools;
mod validation;
pub use orchestration::{installed, managed_discovery, request_managed};
mod transport;

pub use tools::{ControlCall, ControlTool, ExternalMemorySource};
pub use transport::ControlHttpMount;

/// Raw tool result JSON, before the compatibility text copy and RPC framing.
/// The nested string adds at most one byte per encoded byte, so both copies
/// cost at most 144 KiB combined. The transport's 64 KiB limit is inbound only.
pub const MAX_CONTROL_RESULT_BYTES: usize = 48 * 1024;

use crate::{
    CancellationToken,
    gateway_bridge::loopback::{Bearer, Bucket},
    harness::HarnessRole,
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

impl McpScopeSpec {
    /// Shared by the frozen projection and per-call checks. The transport
    /// separately checks expiry and revocation on every request.
    pub(crate) fn permits(&self, tool: ControlTool) -> bool {
        if tool.is_group()
            && (self.matter_id.is_some()
                || self.session_id.is_some()
                || self.group_principal.as_deref() != Some(self.workspace_id.as_str())
                || self.bot_id != self.workspace_id)
        {
            return false;
        }
        if tool.is_roster() && self.matter_id.is_some() {
            return false;
        }
        if tool == ControlTool::BrowserUse || !tool.mounted() || !self.allowed_tools.contains(&tool)
        {
            return false;
        }
        if !tool.is_read_only() && self.permission_tier == RuntimePermissionLevel::Readonly {
            return false;
        }
        if tool.is_lead_only() && !matches!(self.role, HarnessRole::Direct) {
            return false;
        }
        if matches!(tool, ControlTool::MatterUpdate | ControlTool::MatterSubmit)
            && self.matter_id.is_none()
        {
            return false;
        }
        if tool == ControlTool::CommitTaskChanges
            && (matches!(self.role, HarnessRole::Direct)
                || self.matter_id.is_none()
                || self.permission_tier == RuntimePermissionLevel::Readonly)
        {
            return false;
        }
        if matches!(
            tool,
            ControlTool::MatterList
                | ControlTool::MatterRead
                | ControlTool::MatterDiagnostics
                | ControlTool::MatterPost
        ) && matches!(self.role, HarnessRole::Worker)
            && self.matter_id.is_none()
        {
            return false;
        }
        !matches!(
            tool,
            ControlTool::InterBotMail
                | ControlTool::BusListBots
                | ControlTool::MailSend
                | ControlTool::BusBroadcast
                | ControlTool::MailInbox
                | ControlTool::MailReply
        ) || self.mail.is_some()
    }
}

pub struct MailScope {
    pub allowed_recipients: BTreeSet<String>,
    pub parent_delivery_id: Option<String>,
    pub hop_count: u8,
    pub max_hops: u8,
}

pub struct McpScopeSpec {
    pub group_principal: Option<String>,
    pub bot_id: String,
    pub workspace_id: String,
    pub run_id: String,
    pub attempt_id: String,
    pub instance_id: String,
    pub role: HarnessRole,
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
    discovered: CancellationToken,
    spec: McpScopeSpec,
    bearer: Bearer,
    expires: std::time::Instant,
    revoked: CancellationToken,
}

impl McpScopeToken {
    pub fn spec(&self) -> &McpScopeSpec {
        &self.spec
    }

    pub fn is_revoked(&self) -> bool {
        self.revoked.is_cancelled() || std::time::Instant::now() >= self.expires
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ControlError {
    ScopeRevoked,
    UnsupportedMethod,
    ToolNotAllowed,
    Forbidden,
    NotFound,
    InvalidArguments,
    ResourceDenied,
    MailLoop,
    MailRateLimited,
    ApprovalRequired,
    HostDenied,
    HostExecutionFailed,
    HostUnavailable,
    PolicyBlocked,
    PostHookBlocked,
    OutcomeUnknown,
}

impl ControlError {
    fn code(self) -> &'static str {
        match self {
            Self::UnsupportedMethod => "UNSUPPORTED_METHOD",
            Self::ScopeRevoked => "SCOPE_REVOKED",
            Self::ToolNotAllowed => "TOOL_NOT_ALLOWED",
            Self::Forbidden => "FORBIDDEN",
            Self::NotFound => "NOT_FOUND",
            Self::InvalidArguments => "INVALID_ARGUMENTS",
            Self::ResourceDenied => "RESOURCE_DENIED",
            Self::MailLoop => "BUS_LOOP_DETECTED",
            Self::MailRateLimited => "BUS_RATE_LIMITED",
            Self::ApprovalRequired => "APPROVAL_REQUIRED",
            Self::HostDenied => "HOST_DENIED",
            Self::HostExecutionFailed => "HOST_EXECUTION_FAILED",
            Self::HostUnavailable => "HOST_UNAVAILABLE",
            Self::PolicyBlocked => "POLICY_BLOCKED",
            Self::PostHookBlocked => "POST_HOOK_BLOCKED",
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
    mode: Option<crate::harness::ControlSurfaceMode>,
    pub(crate) input_root: Option<std::path::PathBuf>,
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
        Self::mount_scoped(manifest, spec, host, &CancellationToken::new(), None)
    }

    pub(crate) fn mount_scoped(
        manifest: &RuntimeManifest,
        spec: McpScopeSpec,
        host: Arc<dyn PeerControlHost>,
        cancel: &CancellationToken,
        mode: Option<crate::harness::ControlSurfaceMode>,
    ) -> io::Result<Self> {
        if mode == Some(crate::harness::ControlSurfaceMode::None)
            || !(if mode == Some(crate::harness::ControlSurfaceMode::CliFirst) {
                manifest.capabilities.managed_cli_control
            } else {
                manifest.capabilities.mcp_injection
            })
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
            mode,
            input_root: None,
            scope: Arc::new(McpScopeToken {
                discovered: CancellationToken::new(),
                spec,
                bearer: Bearer::generate()?,
                expires: std::time::Instant::now() + Duration::from_secs(86400),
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
        !self.scope.is_revoked()
            && self.scope.spec.permits(tool)
            && (self.mode != Some(crate::harness::ControlSurfaceMode::ThinReadOnlyMcp)
                || tool.thin_read())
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
        if self.mode == Some(crate::harness::ControlSurfaceMode::CliFirst) {
            return json!({"tools":[]});
        }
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
        if !tool.mounted() {
            return Err(ControlError::UnsupportedMethod);
        }
        if matches!(
            tool,
            ControlTool::BusListBots
                | ControlTool::MailSend
                | ControlTool::MatterSpecWrite
                | ControlTool::WorktreeHandoffResolve
                | ControlTool::HostLeaseRequest
                | ControlTool::HostLeaseRelease
                | ControlTool::HostLeaseStatus
                | ControlTool::BusBroadcast
        ) && matches!(self.scope.spec.role, HarnessRole::Worker)
        {
            return Err(ControlError::Forbidden);
        }
        if !self.visible(tool) {
            return Err(ControlError::ToolNotAllowed);
        }
        let scope = &self.scope.spec;
        let args = match validation::normalize(tool, args) {
            Ok(v) => v,
            Err(e) => return Ok(e.encode(tool)),
        };
        let call = match tools::call(tool, scope, args) {
            Err(ControlError::InvalidArguments) => {
                return Ok(validation::ControlValidationError::invalid().encode(tool));
            }
            other => other?,
        };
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
            result = tokio::time::timeout(Duration::from_secs(300), self.host.dispatch(scope, call, &cancel)) => {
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
        let mut result = match (tool, answer) {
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
            (_, ControlResult::HostResult(result))
                if !matches!(tool, ControlTool::MemoryRead | ControlTool::MemoryPropose)
                    || result["ok"] == false =>
            {
                result
            }
            _ => return Err(ControlError::HostExecutionFailed),
        };
        let is_error = result["ok"] == false || result["output"]["ok"] == false;
        let mut text = result.to_string();
        if text.len() > MAX_CONTROL_RESULT_BYTES && tool == ControlTool::MemoryRead {
            result["matchesTruncated"] = json!(true);
            result["readHint"] = json!("Use a more specific query to narrow the memory matches.");
            while text.len() > MAX_CONTROL_RESULT_BYTES
                && result["matches"]
                    .as_array_mut()
                    .and_then(Vec::pop)
                    .is_some()
            {
                text = result.to_string();
            }
        }
        if text.len() > MAX_CONTROL_RESULT_BYTES {
            let mut summary = json!({"outputTruncated":true});
            let output = &result["output"];
            if let Some(ok) = result["ok"].as_bool().or_else(|| output["ok"].as_bool()) {
                summary["ok"] = json!(ok);
            }
            if let Some(reference) = result["evidenceRef"]
                .as_str()
                .filter(|value| value.len() <= 200)
            {
                summary["evidenceRef"] = json!(reference);
            }
            if is_error {
                summary["ok"] = json!(false);
                if let Some(code) = result["error"]
                    .as_str()
                    .or_else(|| output["error"].as_str())
                    .or_else(|| output["code"].as_str())
                    .filter(|value| value.len() <= 200)
                {
                    summary["error"] = json!(code);
                }
            }
            result = summary;
            text = result.to_string();
        }
        let mut response =
            json!({"content":[{"type":"text","text":text}],"structuredContent":result});
        if is_error {
            response["isError"] = json!(true);
        }
        Ok(response)
    }
}

#[cfg(test)]
mod visibility_tests {
    use super::*;
    use crate::manifest::ManifestCatalog;

    struct NoopHost;

    #[async_trait::async_trait]
    impl PeerControlHost for NoopHost {
        async fn dispatch(
            &self,
            _scope: &McpScopeSpec,
            _call: ControlCall,
            _cancel: &CancellationToken,
        ) -> Result<ControlResult, ControlError> {
            Ok(ControlResult::HostResult(json!({"ok": true})))
        }
        fn audit(&self, _event: ControlAuditEvent<'_>) {}
    }

    fn make_server(
        role: HarnessRole,
        matter_id: Option<&str>,
        tier: RuntimePermissionLevel,
        tools: &[ControlTool],
    ) -> PeerControlMcpServer {
        PeerControlMcpServer::mount(
            ManifestCatalog::get("codex").expect("codex manifest"),
            McpScopeSpec {
                group_principal: None,
                bot_id: "bot".into(),
                workspace_id: "workspace".into(),
                run_id: "run-1".into(),
                attempt_id: "try-1".into(),
                instance_id: "codex-default".into(),
                role,
                matter_id: matter_id.map(str::to_owned),
                session_id: Some("conv-1".into()),
                spec_path: None,
                report_target_path: None,
                allowed_tools: tools.iter().copied().collect(),
                permission_tier: tier,
                allow_global_memory: false,
                mail: None,
            },
            Arc::new(NoopHost),
        )
        .expect("mount")
    }

    #[test]
    fn managed_mapping_has_no_orphans() {
        use peer_protocol::orchestration::{MANAGED, managed_route};
        assert_eq!(MANAGED.len(), 63);
        assert_eq!(MANAGED.iter().filter(|r| r.available()).count(), 62);
        for tool in ControlTool::ALL {
            let r = MANAGED.iter().find(|r| r.wire == tool.wire_name()).unwrap();
            assert_eq!(r.available(), tool != ControlTool::BrowserUse);
            for path in &r.paths {
                let args = path.iter().map(|s| s.to_string()).collect::<Vec<_>>();
                assert_eq!(managed_route(&args).unwrap().0.wire, r.wire);
            }
        }
        assert!(ControlTool::from_wire_name("computer_use").is_none());
    }

    #[tokio::test]
    async fn thin_read_only_projection_is_bounded_even_with_an_overbroad_scope() {
        let mut server = make_server(
            HarnessRole::Direct,
            None,
            RuntimePermissionLevel::Readonly,
            &ControlTool::ALL,
        );
        server.mode = Some(crate::harness::ControlSurfaceMode::ThinReadOnlyMcp);
        let list = server.list();
        assert_eq!(list["tools"].as_array().unwrap().len(), 11, "{list}");
        eprintln!("Thin result bytes = {}", list.to_string().len());
        assert!(list.to_string().len() <= 6800);
        let spec = Arc::get_mut(&mut server.scope).unwrap();
        spec.spec.group_principal = Some("workspace".into());
        spec.spec.bot_id = "workspace".into();
        spec.spec.session_id = None;
        let twelve = server.list();
        assert_eq!(twelve["tools"].as_array().unwrap().len(), 13);
        eprintln!("Thin twelve bytes = {}", twelve.to_string().len());
        assert!(twelve.to_string().len() <= 7800);
        for t in ControlTool::ALL {
            assert_eq!(server.visible(t), t.thin_read());
            if !t.thin_read() {
                assert!(server.execute(t, json!({})).await.is_err());
            }
        }
        server.mode = Some(crate::harness::ControlSurfaceMode::CliFirst);
        assert_eq!(server.list(), json!({"tools":[]}));
        assert!(server.visible(ControlTool::MatterRead));
        assert!(server.revoke_scope("run-1", "try-1"));
        assert_eq!(server.visible_tools().count(), 0);
    }

    #[tokio::test]
    async fn worker_cannot_see_or_call_lead_matter_tools() {
        let all_matter = [
            ControlTool::MatterSpecWrite,
            ControlTool::WorktreeHandoffResolve,
            ControlTool::HostLeaseRequest,
            ControlTool::HostLeaseRelease,
            ControlTool::HostLeaseStatus,
            ControlTool::BusBroadcast,
            ControlTool::MailSend,
            ControlTool::BusListBots,
            ControlTool::WaitList,
            ControlTool::WaitShow,
            ControlTool::WaitCreate,
            ControlTool::WaitCancel,
            ControlTool::MatterList,
            ControlTool::MatterRead,
            ControlTool::MatterDispatch,
            ControlTool::MatterPost,
            ControlTool::MatterSubmit,
            ControlTool::MatterCancel,
            ControlTool::MatterResolve,
            ControlTool::MatterHandoffRun,
        ];
        let worker = make_server(
            HarnessRole::Worker,
            Some("matter-1"),
            RuntimePermissionLevel::FullAccess,
            &all_matter,
        );
        for name in [
            "project.worktree.ownerClearFenceAndRemove",
            "owner_clear_fence_and_remove",
            "worktree_owner_clear_fence_and_remove",
        ] {
            assert!(ControlTool::from_wire_name(name).is_none());
            assert!(!worker.list().to_string().contains(name));
        }
        assert!(
            !worker
                .list()
                .to_string()
                .contains("ownerConfirmedNoLiveProcess")
        );
        let visible: BTreeSet<_> = worker.visible_tools().collect();
        for tool in [
            ControlTool::BusListBots,
            ControlTool::MailSend,
            ControlTool::MatterSpecWrite,
            ControlTool::WorktreeHandoffResolve,
            ControlTool::HostLeaseRequest,
            ControlTool::HostLeaseRelease,
            ControlTool::HostLeaseStatus,
            ControlTool::BusBroadcast,
        ] {
            assert!(!visible.contains(&tool));
            assert_eq!(
                worker.execute(tool, json!({})).await,
                Err(ControlError::Forbidden)
            );
        }
        assert!(visible.contains(&ControlTool::MatterList));
        assert!(visible.contains(&ControlTool::MatterRead));
        assert!(visible.contains(&ControlTool::MatterPost));
        assert!(visible.contains(&ControlTool::MatterSubmit));
        for forbidden in [
            ControlTool::WaitList,
            ControlTool::WaitShow,
            ControlTool::WaitCreate,
            ControlTool::WaitCancel,
            ControlTool::MatterDispatch,
            ControlTool::MatterCancel,
            ControlTool::MatterResolve,
            ControlTool::MatterHandoffRun,
        ] {
            assert!(!visible.contains(&forbidden), "worker saw {forbidden:?}");
            assert_eq!(
                worker.execute(forbidden, match forbidden{
                    ControlTool::WaitList=>json!({"matter_id":"matter-other"}),
                    ControlTool::WaitCancel=>json!({"wait_id":"peer-wait","expected_version":1,"operation_id":"cancel"}),
                    _=>json!({})
                }).await,
                Err(ControlError::ToolNotAllowed)
            );
        }
    }

    #[tokio::test]
    async fn direct_role_gates_matter_tools_by_permission_tier() {
        let lead_tools = [
            ControlTool::MatterList,
            ControlTool::MatterRead,
            ControlTool::MatterDispatch,
            ControlTool::MatterPost,
            ControlTool::MatterCancel,
            ControlTool::MatterResolve,
            ControlTool::MatterHandoffRun,
        ];
        let readonly = make_server(
            HarnessRole::Direct,
            None,
            RuntimePermissionLevel::Readonly,
            &lead_tools,
        );
        let visible_ro: BTreeSet<_> = readonly.visible_tools().collect();
        assert_eq!(
            visible_ro,
            BTreeSet::from([ControlTool::MatterList, ControlTool::MatterRead])
        );
        assert_eq!(
            readonly
                .execute(ControlTool::MatterDispatch, json!({}))
                .await,
            Err(ControlError::ToolNotAllowed)
        );

        for tier in [
            RuntimePermissionLevel::Ask,
            RuntimePermissionLevel::AutoWorkspace,
            RuntimePermissionLevel::FullAccess,
        ] {
            let server = make_server(HarnessRole::Direct, None, tier, &lead_tools);
            let visible: BTreeSet<_> = server.visible_tools().collect();
            assert_eq!(visible.len(), lead_tools.len(), "tier={tier:?}");
        }
    }
}
mod gates;
mod waits;
mod workbench;

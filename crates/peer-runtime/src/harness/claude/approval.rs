//! The Claude driver owns wire execution. The conversation host owns the
//! permission grant, file claim, and tool settlement.
use super::{ClaudeObservation, ClaudeStreamJsonDriver, ClaudeToolRequest, ClaudeToolTarget, hook};
use crate::{
    CancellationToken,
    capability::{CapabilityError, CapabilityError as HostError, ProviderPermission},
    conversation_host::DirectTurnToolExecutor,
    model::ModelToolCall,
    providers::{
        CapabilityProvider, EffectAdmission, EffectFuture, EffectOutcome, PreparedEffect,
        ProviderCall,
    },
};
use peer_protocol::ExecutionResourceScope;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tokio::sync::oneshot;

const READ: &str = "local.file.read";
const WRITE: &str = "local.file.edit";
const SHELL: &str = "local.shell.exec";
const READ_ALIAS: &str = "claude_review_read";
const WRITE_ALIAS: &str = "claude_review_edit";
const SHELL_ALIAS: &str = "claude_review_shell";

#[derive(Clone, Default)]
pub struct ClaudeApprovalBridge(Arc<Mutex<Option<Call>>>);

struct Call {
    args: Value,
    target: PathBuf,
    capability: &'static str,
    force_approval: bool,
    admitted: oneshot::Sender<()>,
    settlement: oneshot::Receiver<EffectOutcome>,
}

impl ClaudeApprovalBridge {
    pub fn capabilities() -> [String; 3] {
        [READ.into(), WRITE.into(), SHELL.into()]
    }

    pub async fn review(
        &self,
        driver: &mut ClaudeStreamJsonDriver,
        host: &mut DirectTurnToolExecutor<'_>,
        request: ClaudeToolRequest,
        cancel: &CancellationToken,
        authority: &(dyn Fn() -> bool + Sync),
        observe: &mut (dyn FnMut(ClaudeObservation) + Send),
    ) -> Result<(), &'static str> {
        let id = request.id.clone();
        let tool_name = request.tool;
        let tool_input = request.input.clone();
        let (capability, alias, target, args) = match &request.kind {
            ClaudeToolTarget::File { target, .. } => {
                let read = request.tool == "Read";
                (
                    if read { READ } else { WRITE },
                    if read { READ_ALIAS } else { WRITE_ALIAS },
                    target.clone(),
                    json!({
                        "path": target,
                        "operation": request.tool,
                        "inputDigest": request.digest,
                    }),
                )
            }
            ClaudeToolTarget::Shell { command, cwd } => (
                SHELL,
                SHELL_ALIAS,
                cwd.clone(),
                json!({
                    "command": command,
                    "cwd": cwd,
                    "operation": request.tool,
                    "inputDigest": request.digest,
                }),
            ),
        };
        let (admitted, admission) = oneshot::channel();
        let (outcome, settlement) = oneshot::channel();
        let projection = host.projection_guard().map_err(|error| error.0)?;
        *self.0.lock().map_err(|_| "runtime_approval_unavailable")? = Some(Call {
            args: args.clone(),
            target,
            capability,
            force_approval: request.force_approval,
            admitted,
            settlement,
        });
        driver.set_review_in_flight(true);
        let effect = host.execute_with_id(
            id.clone(),
            ModelToolCall {
                name: alias.into(),
                arguments: args,
                native_chat: None,
            },
        );
        tokio::pin!(effect);
        let mut finished = false;
        let mut aborted = None;
        let allow = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                aborted = Some("CANCELLED");
                false
            }
            _ = tokio::time::sleep(hook::REVIEW_BUDGET) => {
                aborted = Some("runtime_approval_expired");
                false
            }
            _ = &mut effect => {
                finished = true;
                false
            }
            result = admission => {
                let granted = result.is_ok();
                let current = projection.check().is_ok() && authority() && !cancel.is_cancelled();
                if granted && !current {
                    aborted = Some("runtime_authority_changed");
                }
                granted && current
            }
            error = driver.wait_during_review() => {
                aborted = Some(error);
                false
            }
        };
        let wire = async {
            if !driver.decide(request, allow).await? {
                let _ = outcome.send(EffectOutcome::not_dispatched("runtime_approval_denied"));
                return Ok(false);
            }
            loop {
                match driver.next(cancel).await? {
                    ClaudeObservation::ToolResult {
                        id: observed,
                        succeeded,
                        name,
                        input,
                        output_preview,
                        exit_code,
                    } if observed == id => {
                        let mut output = json!({
                            "status": if succeeded { "success" } else { "failed" },
                            "tool": name,
                        });
                        if let Some(code) = exit_code {
                            output["exitCode"] = json!(code);
                        }
                        if let Some(preview) = output_preview.as_deref() {
                            output["outputPreview"] = json!(preview);
                        }
                        let _ = outcome.send(if succeeded {
                            EffectOutcome {
                                status: "success",
                                output,
                                error: None,
                                input_diagnostic: None,
                                artifacts: vec![],
                                ended: true,
                                materialization: None,
                                not_dispatched: false,
                            }
                        } else {
                            EffectOutcome {
                                status: "error",
                                output,
                                error: Some("claude_tool_failed"),
                                input_diagnostic: None,
                                artifacts: vec![],
                                ended: true,
                                materialization: None,
                                not_dispatched: false,
                            }
                        });
                        observe(ClaudeObservation::ToolResult {
                            id: observed,
                            name,
                            succeeded,
                            input,
                            output_preview,
                            exit_code,
                        });
                        return Ok(true);
                    }
                    ClaudeObservation::Approval(other) => {
                        driver.defer_approval(other).await?;
                    }
                    ClaudeObservation::Completed { .. } => {
                        return Err("runtime_attempt_effect_unknown");
                    }
                    observation => observe(observation),
                }
            }
        }
        .await;
        if let Ok(mut call) = self.0.lock() {
            call.take();
        }
        if !finished {
            if wire.is_err() || aborted.is_some() {
                // If a host grant was emitted but the action could not be
                // observed, the conversation keeps the unsettled effect.
                cancel.cancel();
            }
            let _ = effect.await;
        }
        driver.set_review_in_flight(false);
        let flushed = driver.flush_pending_transcript();
        if let Some(error) = aborted {
            return Err(error);
        }
        flushed?;
        if matches!(wire, Ok(false)) {
            observe(ClaudeObservation::ToolDenied {
                id,
                name: tool_name,
                input: tool_input,
                reason: "approval_denied",
            });
        }
        wire.map(|_| ())
    }
}

impl CapabilityProvider for ClaudeApprovalBridge {
    fn manifests(&self) -> Vec<(String, Value)> {
        [
            (READ_ALIAS, READ, "Review Claude file read", "L1_local_read"),
            (
                WRITE_ALIAS,
                WRITE,
                "Review Claude file change",
                "L2_local_write",
            ),
            (
                SHELL_ALIAS,
                SHELL,
                "Review Claude shell command",
                "L3_external_write",
            ),
        ]
        .into_iter()
        .map(|(alias, capability, label, risk)| {
            (
                alias.into(),
                json!({
                    "capabilityId":capability,"displayName":label,"description":label,
                    "riskLevel":risk,"modeScopes":["chat"],"inputSchema":{"type":"object"},
                }),
            )
        })
        .collect()
    }

    fn prepare(
        &mut self,
        capability: &str,
        args: Value,
        _: &Path,
        _: &Path,
    ) -> Result<Box<dyn PreparedEffect>, CapabilityError> {
        let call = self
            .0
            .lock()
            .map_err(|_| CapabilityError("runtime_approval_unavailable"))?
            .take()
            .filter(|call| call.args == args && call.capability == capability)
            .ok_or(CapabilityError("runtime_approval_missing"))?;
        if capability == SHELL {
            use crate::approval_kernel::{
                AccessTier, ActionKind, ApprovalContext, ApprovalRequest, ApprovalVerdict,
                evaluate_with_secret_guard,
            };
            let command = args["command"].as_str().unwrap_or_default();
            let mut ctx =
                ApprovalContext::new(AccessTier::AskBeforeLocal, false, call.target.clone());
            ctx.write_roots.push(call.target.clone());
            let req = ApprovalRequest::new(ActionKind::RunCommand {
                command: command.to_owned(),
                cwd: call.target.clone(),
                argv: Vec::new(),
            });
            if !call.target.is_dir()
                || command.is_empty()
                || matches!(
                    evaluate_with_secret_guard(&ctx, req),
                    ApprovalVerdict::Deny { .. }
                )
            {
                return Err(CapabilityError("runtime_scope_mismatch"));
            }
        }
        Ok(Box::new(Effect { call, gate: None }))
    }
}

struct Effect {
    call: Call,
    gate: Option<EffectAdmission>,
}
impl PreparedEffect for Effect {
    fn args(&self) -> &Value {
        &self.call.args
    }

    fn working_directory(&self) -> Option<&Path> {
        (self.call.capability == SHELL).then_some(self.call.target.as_path())
    }

    fn permission(&self) -> ProviderPermission {
        match self.call.capability {
            READ => ProviderPermission::Read,
            SHELL => ProviderPermission::Shell,
            _ => ProviderPermission::FileWrite,
        }
    }

    fn read_scope(&self) -> Result<Option<&Path>, HostError> {
        Ok((self.call.capability == READ).then_some(self.call.target.as_path()))
    }

    fn requires_once_approval(&self) -> bool {
        self.call.capability == SHELL && self.call.force_approval
    }

    fn requires_scoped_approval(&self) -> bool {
        self.call.capability != SHELL && self.call.force_approval
    }

    fn write_scope_facts(&self) -> Option<Value> {
        (self.call.capability == WRITE).then(|| json!({"path":self.call.target}))
    }

    fn scopes(&self) -> Result<Vec<ExecutionResourceScope>, CapabilityError> {
        if self.call.capability == WRITE {
            Ok(vec![ExecutionResourceScope::File {
                path: self
                    .call
                    .target
                    .to_str()
                    .ok_or(CapabilityError("runtime_scope_mismatch"))?
                    .into(),
            }])
        } else {
            Ok(vec![])
        }
    }

    fn admission(&mut self, gate: EffectAdmission) {
        self.gate = Some(gate);
    }

    fn start(
        self: Box<Self>,
        _: ProviderCall,
        cancel: CancellationToken,
    ) -> Result<EffectFuture, CapabilityError> {
        let gate = self
            .gate
            .ok_or(CapabilityError("runtime_approval_unavailable"))?;
        let Call {
            admitted,
            settlement,
            ..
        } = self.call;
        Ok(Box::pin(async move {
            if let Err(error) = gate.check().await {
                return EffectOutcome::not_dispatched(error.0);
            }
            if admitted.send(()).is_err() {
                return EffectOutcome::not_dispatched("runtime_approval_expired");
            }
            tokio::select! {
                biased;
                result = settlement => result.unwrap_or_else(|_| EffectOutcome::failed("execution_outcome_unknown")),
                _ = cancel.cancelled() => EffectOutcome::failed("execution_outcome_unknown"),
            }
        }))
    }
}

/// A private bridge callback, a host approval, and a checked launcher must all
/// refer to this same action. The CLI callback token authenticates transport.
#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ShellBinding {
    run: String,
    attempt: String,
    lease: String,
    session: String,
    tool_use: String,
    param_hash: String,
    worktree: String,
    policy_epoch: u64,
    egress_revision: u64,
}

#[cfg(test)]
pub(super) struct ShellTicket {
    binding: Option<ShellBinding>,
    expires: tokio::time::Instant,
}

#[cfg(test)]
impl ShellTicket {
    pub(super) fn consume(
        &mut self,
        binding: &ShellBinding,
        current: &peer_sandbox::claude_shell_gate::ClaudeShellAdmissionInput<'_>,
        cancel: &CancellationToken,
    ) -> bool {
        use peer_sandbox::claude_shell_gate::{
            ClaudeShellAdmission, evaluate_claude_shell_admission,
        };
        self.binding.take().as_ref() == Some(binding)
            && tokio::time::Instant::now() < self.expires
            && !cancel.is_cancelled()
            && evaluate_claude_shell_admission(current) == ClaudeShellAdmission::Allowed
    }
}

pub(super) fn shell_param_hash(callback: &hook::Request) -> Option<String> {
    let args = callback.tool_input.as_object()?;
    if callback.tool_name != "Bash"
        || !args.keys().all(|key| {
            matches!(
                key.as_str(),
                "command" | "description" | "timeout" | "run_in_background"
            )
        })
        || !args
            .get("command")
            .and_then(Value::as_str)
            .is_some_and(|command| {
                !command.is_empty() && command.len() <= 4096 && !command.contains('\0')
            })
        || args
            .get("run_in_background")
            .is_some_and(|value| value != false)
        || args
            .get("description")
            .is_some_and(|value| !value.is_string())
        || args
            .get("timeout")
            .is_some_and(|value| !value.as_u64().is_some_and(|ms| (1..=600_000).contains(&ms)))
    {
        return None;
    }
    super::super::approval::digest(&callback.tool_input)
}

#[cfg(test)]
pub(super) fn shell_binding(
    callback: &hook::Request,
    frozen: &peer_protocol::runtime_harness::RuntimeFrozenIdentity,
    lease: &str,
    epoch: u64,
    egress_revision: u64,
) -> Option<ShellBinding> {
    if lease.is_empty() || epoch == 0 || egress_revision == 0 {
        return None;
    }
    Some(ShellBinding {
        run: frozen.run_id.clone(),
        attempt: frozen.attempt_id.clone(),
        lease: lease.into(),
        session: callback.session_id.clone(),
        tool_use: callback.tool_use_id.clone(),
        param_hash: shell_param_hash(callback)?,
        worktree: frozen.worktree_id.clone()?,
        policy_epoch: epoch,
        egress_revision,
    })
}

#[cfg(test)]
pub(crate) fn evaluate_for_test(
    ctx: &crate::approval_kernel::ApprovalContext,
    req: crate::approval_kernel::ApprovalRequest,
) -> crate::approval_kernel::ApprovalVerdict {
    crate::approval_kernel::evaluate_with_secret_guard(ctx, req)
}

#[cfg(test)]
mod shell_tests {
    use super::*;
    use peer_sandbox::{
        claude_shell_gate::{ClaudeShellAdmissionInput, CredentialIsolation, PermissionTier},
        sandbox::SandboxAvailability,
    };

    #[tokio::test]
    async fn verified_fixture_ticket_is_one_use_and_bound_to_the_current_action() {
        let frozen = serde_json::from_value(json!({
            "runRuntimeKind":"claude_code", "runtimeInstanceId":"fixture",
            "model":null, "effort":null, "profileRevision":null, "accountScope":null,
            "accountUsageRevision":null, "worktreeId":"fixture-worktree",
            "runId":"run", "turnId":"turn", "attemptId":"attempt",
        }))
        .unwrap();
        let request = |command| hook::Request {
            session_id: "session".into(),
            cwd: "/worktree".into(),
            hook_event_name: "PreToolUse".into(),
            tool_name: "Bash".into(),
            tool_use_id: "tool".into(),
            tool_input: json!({"command":command}),
        };
        let binding = shell_binding(&request("echo allowed"), &frozen, "lease", 1, 1).unwrap();
        let make = || ShellTicket {
            binding: Some(binding.clone()),
            expires: tokio::time::Instant::now() + hook::REVIEW_BUDGET,
        };
        let proof = ClaudeShellAdmissionInput {
            permission: PermissionTier::Ask,
            sandbox: &SandboxAvailability::VerifiedFull,
            worktree_verified: true,
            private_approval_bridge_verified: true,
            egress_binding_verified: true,
            credentials: CredentialIsolation::VerifiedGateway,
            single_use_launch_ticket_verified: true,
        };
        let cancel = CancellationToken::new();
        let mut ticket = make();
        assert!(ticket.consume(&binding, &proof, &cancel));
        assert!(!ticket.consume(&binding, &proof, &cancel));
        for other in [
            shell_binding(&request("echo changed"), &frozen, "lease", 1, 1).unwrap(),
            shell_binding(&request("echo allowed"), &frozen, "other-lease", 1, 1).unwrap(),
            shell_binding(&request("echo allowed"), &frozen, "lease", 2, 1).unwrap(),
            shell_binding(&request("echo allowed"), &frozen, "lease", 1, 2).unwrap(),
        ] {
            let mut ticket = make();
            assert!(!ticket.consume(&other, &proof, &cancel));
            assert!(!ticket.consume(&binding, &proof, &cancel));
        }
        let mut expired = make();
        expired.expires = tokio::time::Instant::now();
        assert!(!expired.consume(&binding, &proof, &cancel));
        let mut revoked = make();
        cancel.cancel();
        assert!(!revoked.consume(&binding, &proof, &cancel));
    }
}

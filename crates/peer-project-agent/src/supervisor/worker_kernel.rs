//! Layer 2-B unified worker execution kernel (ADR 167 D7/D8, ADR 173 §5).
//!
//! Converges built-in `PeerNative` and external `Codex` / `ClaudeCode` / `Acp`
//! delegated worker runs onto ONE preparation, authority-guard, cancel-cause,
//! `DriverTurnKernel` (7-event standard IR), and settlement pipeline. No brand
//! branching exists here; engines differ only by their `RuntimeKind` protocol
//! transport.

use super::*;
use crate::runner::driver_kernel::DriverTurnKernel;
use peer_protocol::{
    driver_ir::{ContentChannel, DriverEvent, ToolCallOutcome},
    project_matter::WorkerCheckoutFailure,
    runtime_harness::{RuntimeFrozenIdentity, RuntimeKind},
};
use peer_runtime::{
    conversation_host::ConversationAccess,
    harness::{AuthorityCheck, RuntimePermissionTranslator},
};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WorkerDriverKind {
    PeerNative,
    External(RuntimeKind),
}

impl WorkerDriverKind {
    pub(super) fn from_plan(plan: &Value) -> Self {
        match plan["delegationOrigin"]["workerRuntimeSelection"]["binding"]["kind"].as_str() {
            Some("codex") => Self::External(RuntimeKind::Codex),
            Some("claude_code") => Self::External(RuntimeKind::ClaudeCode),
            Some("acp") => Self::External(RuntimeKind::Acp),
            _ => Self::PeerNative,
        }
    }

    pub(super) fn is_external(self) -> bool {
        matches!(self, Self::External(_))
    }

    #[allow(dead_code)]
    pub(super) fn runtime_kind(self) -> RuntimeKind {
        match self {
            Self::PeerNative => RuntimeKind::Peer,
            Self::External(kind) => kind,
        }
    }
}

/// Shared cancellation/interruption taxonomy for ALL four worker engines.
/// Unknown causes are never fabricated as `user_cancelled`.
pub(super) fn classify_worker_cancel_cause(raw: Option<&str>) -> &'static str {
    match raw.map(str::trim) {
        Some("user_cancelled" | "user_cancel") => "user_cancelled",
        Some("matter handoff" | "host_handoff_replaced") => "host_handoff_replaced",
        Some("host_shutdown") => "host_shutdown",
        Some("host_lease_takeover") => "host_lease_takeover",
        Some("lease_lost") => "lease_lost",
        Some("authority_changed" | "runtime_authority_changed") => "authority_changed",
        Some("policy_revoked") => "policy_revoked",
        Some("watcher_lost") => "watcher_lost",
        Some("authority_check_unavailable") => "authority_check_unavailable",
        Some("approval_interleaved" | "runtime_approval_interleaved") => "approval_interleaved",
        Some("approval_expired" | "runtime_approval_expired") => "approval_expired",
        Some("engine_interrupted") => "engine_interrupted",
        _ => "engine_interrupted",
    }
}

pub(super) fn resolve_worker_cancel_cause(
    lease_lost: bool,
    plan_reason: Option<&str>,
) -> &'static str {
    if lease_lost {
        "lease_lost"
    } else {
        classify_worker_cancel_cause(
            peer_runtime::harness::worker::current_worker_cancel_cause().or(plan_reason),
        )
    }
}

pub(super) fn is_interrupted_reason_code(reason_code: &str) -> bool {
    matches!(
        reason_code,
        "authority_changed"
            | "policy_revoked"
            | "host_lease_takeover"
            | "watcher_lost"
            | "authority_check_unavailable"
            | "approval_interleaved"
            | "approval_expired"
            | "lease_lost"
    )
}

pub(super) fn error_reason_code(error: &'static str) -> &'static str {
    match error {
        "runtime_authority_changed" => "authority_changed",
        "runtime_approval_interleaved" => "approval_interleaved",
        "runtime_approval_expired" => "approval_expired",
        other => other,
    }
}

pub(super) fn outcome(
    status: &'static str,
    content: String,
    tool_calls: usize,
    error: Option<&'static str>,
) -> EpisodeOutcome {
    EpisodeOutcome {
        status,
        content,
        tool_calls,
        stop: json!({"status": status, "error": error}),
        failure_detail: None,
        usage: peer_runtime::usage_accounting::RuntimeUsageAccounting::default().snapshot(),
        lifetime_usage: None,
        context_accounting: json!({}),
    }
}

pub(super) fn cancel_outcome(
    lease_lost: bool,
    plan_reason: Option<&str>,
    content: String,
    tool_calls: usize,
) -> EpisodeOutcome {
    let cause = resolve_worker_cancel_cause(lease_lost, plan_reason);
    let status = if cause == "user_cancelled" {
        "cancelled"
    } else {
        "interrupted"
    };
    let mut res = outcome(status, content, tool_calls, Some(cause));
    res.stop["failureReasonCode"] = json!(cause);
    res
}

pub(super) fn error_outcome(
    error: &'static str,
    content: String,
    tool_calls: usize,
    launch_stage: bool,
) -> EpisodeOutcome {
    let reason_code = error_reason_code(error);
    let status = if is_interrupted_reason_code(reason_code) {
        "interrupted"
    } else {
        "failed"
    };
    let mut res = outcome(status, content, tool_calls, Some(error));
    res.stop["failureReasonCode"] = json!(reason_code);
    if launch_stage {
        res.stop["failureStage"] = json!("launch");
    }
    res
}

pub(super) fn mark_unknown(plan: &mut Value) {
    plan["status"] = json!("paused");
    plan["delegationOrigin"]["phase"] = json!("awaiting_outcome");
    plan["delegationOrigin"]["runtimeOutcome"] = json!("unknown");
    plan["runner"]["status"] = json!("blocked");
    plan["runner"]["blockedReason"] = json!("execution_outcome_unknown");
    plan["updatedAt"] = json!(now_iso());
}

/// Thin wrapper binding one worker attempt to the single ADR 167 D7
/// `DriverTurnKernel` (7-event standard IR) across all four engines.
pub(super) struct WorkerTurnKernel {
    inner: DriverTurnKernel,
    started: bool,
    active_tools: HashSet<String>,
}

impl WorkerTurnKernel {
    pub(super) fn new(frozen: &RuntimeFrozenIdentity, root: Option<&Path>) -> Self {
        Self {
            inner: DriverTurnKernel::new(frozen, root),
            started: false,
            active_tools: HashSet::new(),
        }
    }

    pub(super) fn mark_started(&mut self, frozen: &RuntimeFrozenIdentity, resumed: bool) {
        if self.started {
            return;
        }
        self.started = true;
        self.inner.emit(DriverEvent::Started {
            native_session_id: None,
            resumed,
            runtime_kind: frozen.run_runtime_kind,
            manifest_id: frozen
                .manifest_id
                .clone()
                .unwrap_or_else(|| "peer".to_owned()),
            instance_id: frozen.runtime_instance_id.clone(),
            effective_model: frozen.model.clone(),
            effective_effort: frozen.effort.clone(),
        });
    }

    pub(super) fn text(&mut self, text: &str) {
        if !text.is_empty() && self.started {
            self.inner.emit(DriverEvent::ContentDelta {
                channel: ContentChannel::Text,
                text: text.to_owned(),
                item_id: None,
            });
        }
    }

    pub(super) fn thinking(&mut self, text: &str) {
        if !text.is_empty() && self.started {
            self.inner.emit(DriverEvent::ContentDelta {
                channel: ContentChannel::Reasoning,
                text: text.to_owned(),
                item_id: None,
            });
        }
    }

    pub(super) fn tool_started(&mut self, id: &str, name: &str) {
        if self.started && self.active_tools.insert(id.to_owned()) {
            self.inner.request(id, name, None);
        }
    }

    pub(super) fn tool_finished(&mut self, id: &str, name: &str, state: &str) {
        if !self.started {
            return;
        }
        if self.active_tools.insert(id.to_owned()) {
            self.inner.request(id, name, None);
        }
        if self.active_tools.remove(id) {
            let success = matches!(state, "completed" | "success");
            self.inner
                .complete(id, name, success, &json!({ "status": state }), 0);
        }
    }

    pub(super) fn finish(&mut self, status: &str, error_code: Option<&str>) {
        if !self.started || self.inner.terminal.is_some() {
            return;
        }
        for id in self.active_tools.drain().collect::<Vec<_>>() {
            let outcome = match status {
                "cancelled" | "interrupted" => ToolCallOutcome::Cancelled,
                _ => ToolCallOutcome::Failed,
            };
            self.inner.emit(DriverEvent::ToolCallCompleted {
                call_id: id,
                tool_name: "tool".into(),
                outcome,
                result_preview: None,
                error: None,
                duration_ms: None,
            });
        }
        let code = match status {
            "completed" | "waiting_agent" => None,
            "cancelled" => Some("CANCELLED"),
            _ => Some(error_code.unwrap_or("runtime_turn_failed")),
        };
        let _ = self.inner.close(code);
    }
}

/// Single host-computed execution plan shared identically by built-in
/// `PeerNative` and external `Codex` / `ClaudeCode` / `Acp` workers.
pub(super) struct WorkerExecutionPlan {
    #[allow(dead_code)]
    pub(super) driver: WorkerDriverKind,
    pub(super) workspace_id: String,
    #[allow(dead_code)]
    pub(super) session_id: String,
    pub(super) plan_id: String,
    pub(super) epoch: u64,
    pub(super) generation: String,
    pub(super) matter_id: Option<String>,
    pub(super) read_only: bool,
    pub(super) is_worktree: bool,
    pub(super) repair: bool,
    pub(super) execution_root: PathBuf,
    pub(super) worktree_id: Option<String>,
    pub(super) access: ConversationAccess,
    pub(super) policy: (peer_protocol::LocalAccessLevel, u64),
    pub(super) permissions: RuntimePermissionTranslator,
    pub(super) allowlist: Vec<String>,
    pub(super) verified_read_roots: Vec<PathBuf>,
    pub(super) external_non_protected_reads: bool,
}

impl WorkerExecutionPlan {
    pub(super) fn verify_checkout(&self, supervisor: &SessionSupervisor, binding: &Value) -> bool {
        if self.is_worktree {
            crate::worktree::verify_binding(binding)
        } else {
            self.execution_root.is_dir()
                && supervisor.workspace_binding_current(&self.workspace_id, &self.execution_root)
                && crate::worktree::verify_target(
                    &supervisor.data_home,
                    &self.execution_root,
                    binding,
                )
        }
    }

    pub(super) fn apply_scope_and_read_roots(
        &self,
        mut runtime: NativeConversationRuntime,
        binding: &Value,
    ) -> Result<NativeConversationRuntime, ProjectError> {
        let should_bind_scope = !self.read_only
            || (self.execution_root.is_dir() && binding["executionRoot"].is_string())
            || (self.read_only && self.execution_root.is_dir());
        if should_bind_scope {
            runtime = runtime.with_verified_delivery_scope(&self.execution_root, &self.plan_id)?;
        }
        if !self.read_only
            && binding["executionIsolation"] == "worktree"
            && let Some(repository) = binding["repoRoot"].as_str()
        {
            runtime = runtime.with_task_repository(Path::new(repository))?;
        }
        for read_root in &self.verified_read_roots {
            runtime = runtime.with_verified_read_root(read_root);
        }
        if self.external_non_protected_reads {
            runtime = runtime.with_external_non_protected_reads(true);
        }
        Ok(runtime)
    }

    pub(super) fn build_task_commit(
        &self,
        supervisor: &SessionSupervisor,
        binding: &Value,
        frozen: &RuntimeFrozenIdentity,
    ) -> Option<crate::worktree::TaskCommitProvider> {
        (!self.read_only
            && self.is_worktree
            && binding["executionIsolation"] == "worktree"
            && self.allowlist.iter().any(|capability| {
                matches!(capability.as_str(), "local.file.write" | "local.file.edit")
            }))
        .then(|| {
            crate::worktree::TaskCommitProvider::new(
                supervisor.worktrees.clone(),
                binding.clone(),
                frozen,
            )
            .with_scope(self.workspace_id.clone(), self.matter_id.clone())
        })
    }

    pub(super) fn check_authority(
        &self,
        supervisor: &SessionSupervisor,
        host_epoch: Option<&str>,
        owns: &(dyn Fn() -> bool + Send + Sync),
    ) -> AuthorityCheck {
        if let (Some(hub), Some(epoch)) = (supervisor.parent_coordination.as_ref(), host_epoch) {
            match hub.check_generation(&self.workspace_id, epoch) {
                AuthorityCheck::Valid => {}
                other => return other,
            }
        } else if !owns() {
            return AuthorityCheck::DowngradedOrReplaced("host_lease_takeover");
        }
        match self.access.snapshot() {
            Ok((current_level, _)) => {
                if peer_runtime::conversation_host::access_level_rank(current_level)
                    < peer_runtime::conversation_host::access_level_rank(self.policy.0)
                {
                    AuthorityCheck::DowngradedOrReplaced("policy_revoked")
                } else {
                    AuthorityCheck::Valid
                }
            }
            Err(err) if err.0 == "access_identity_invalid" => {
                AuthorityCheck::DowngradedOrReplaced("policy_revoked")
            }
            Err(_) => AuthorityCheck::TransientError("authority_check_unavailable"),
        }
    }
}

impl SessionSupervisor {
    /// Single host-authoritative derivation of `VerifiedSiblingWorktreeSet`
    /// shared identically by built-in and external workers (ADR 173 §5.2).
    pub(super) fn compute_worker_verified_read_roots(
        &self,
        plan: &Value,
        workspace_id: &str,
        scope_root: &Path,
    ) -> Vec<PathBuf> {
        let origin = &plan["delegationOrigin"];
        let origin_ws_path = plan["originWorkspacePath"].as_str().map(Path::new);
        let goal_text = plan["goal"].as_str().unwrap_or_default();
        let followup_text = origin["followUpPrompt"].as_str().unwrap_or_default();
        let spec_preview = origin["matterId"]
            .as_str()
            .and_then(|matter| {
                crate::matter::spec_files::WorkerSpecification::load(
                    &self.data_home,
                    workspace_id,
                    matter,
                    origin["matterBriefRevision"].as_u64().unwrap_or(1),
                )
                .ok()
            })
            .and_then(|spec| {
                peer_store::MatterFiles::new(&self.data_home)
                    .read_artifact_slice(
                        &spec.artifact.matter_id,
                        &format!("spec/v{}.md", spec.revision),
                        0,
                        64 * 1024,
                    )
                    .ok()
                    .and_then(|slice| String::from_utf8(slice.bytes).ok())
            })
            .unwrap_or_default();
        let workspace_plans = self.list_workspace_plans(workspace_id);
        crate::worktree::resolve_verified_sibling_worktrees(
            &self.data_home,
            workspace_id,
            scope_root,
            origin_ws_path,
            &[goal_text, followup_text, spec_preview.as_str()],
            &workspace_plans,
        )
    }

    /// Single preflight planner for BOTH built-in (`PeerNative`) and external
    /// (`Codex` / `ClaudeCode` / `Acp`) delegated workers.
    pub(super) fn prepare_worker_execution_plan(
        &self,
        plan: &Value,
        workspace_id: &str,
        session_id: &str,
        read_only_override: Option<bool>,
        allowlist_override: Option<Vec<String>>,
        target_fallback: Option<&Path>,
    ) -> Result<WorkerExecutionPlan, ProjectError> {
        let driver = WorkerDriverKind::from_plan(plan);
        let origin = &plan["delegationOrigin"];
        let plan_id = plan["planId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?
            .to_owned();
        let epoch = origin["followUpEpoch"].as_u64().unwrap_or_default();
        let generation = origin["executionGeneration"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if driver.is_external() && generation.is_empty() {
            return Err(ProjectError::code("INVALID_PLAN"));
        }
        let binding = &plan["deliveryBinding"];
        let (is_worktree, execution_root) = if driver.is_external() {
            let wt = match binding["effectiveIsolation"].as_str() {
                Some("worktree") => true,
                Some("none") => false,
                _ => return Err(ProjectError::code("runtime_checkout_unverified")),
            };
            let root = if wt {
                PathBuf::from(
                    binding["worktreePath"]
                        .as_str()
                        .ok_or(WorkerCheckoutFailure::WorktreeRootUnmanaged)?,
                )
            } else {
                let raw = binding["executionRoot"]
                    .as_str()
                    .or_else(|| binding["targetWorkspacePath"].as_str())
                    .ok_or(WorkerCheckoutFailure::ScopeMismatch)?;
                let canonical = Path::new(raw)
                    .canonicalize()
                    .map_err(|_| WorkerCheckoutFailure::ScopeMismatch)?;
                if !canonical.is_dir()
                    || !self.workspace_binding_current(workspace_id, &canonical)
                    || !crate::worktree::verify_target(&self.data_home, &canonical, binding)
                {
                    return Err(WorkerCheckoutFailure::ScopeMismatch.into());
                }
                canonical
            };
            (wt, root)
        } else {
            let wt = binding["executionIsolation"] == "worktree";
            let root = match binding["executionRoot"].as_str() {
                Some(raw) if wt => PathBuf::from(raw),
                Some(raw) => std::fs::canonicalize(raw).unwrap_or_else(|_| PathBuf::from(raw)),
                None => target_fallback
                    .map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()))
                    .ok_or_else(|| ProjectError::code("WORKSPACE_NOT_FOUND"))?,
            };
            (wt, root)
        };
        let worktree_id = if driver.is_external() && is_worktree {
            let (dev, ino) = peer_store::path_dev_ino(&execution_root)
                .map_err(|_| WorkerCheckoutFailure::WorktreeIdentityMismatch)?;
            Some(format!("{dev:x}-{ino:x}"))
        } else {
            None
        };
        let access = delegated_access(&self.data_home, workspace_id)?;
        let policy = access.snapshot()?;
        let read_only = read_only_override.unwrap_or_else(|| origin["readOnly"] == true);
        if driver.is_external()
            && !read_only
            && policy.0 == peer_protocol::LocalAccessLevel::RestrictedLocal
        {
            return Err(ProjectError::code("write_not_authorized"));
        }
        let repair = plan["handoffRepair"]["targetTip"].is_string();
        let permissions = if read_only {
            RuntimePermissionTranslator::ReadOnly
        } else if repair && policy.0 == peer_protocol::LocalAccessLevel::FullLocal {
            RuntimePermissionTranslator::AutoWorkspace
        } else {
            policy.0.into()
        };
        let mut allowlist = match allowlist_override {
            Some(list) => list,
            None => {
                crate::resolve_work_session_profile(plan, "worker")
                    .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?
                    .allowlist
            }
        };
        if repair {
            if driver.is_external() {
                allowlist.retain(|cap| !cap.starts_with("local.shell."));
            } else {
                allowlist.retain(|cap| {
                    matches!(
                        cap.as_str(),
                        "local.file.read"
                            | "local.file.search"
                            | "local.file.list"
                            | "local.file.write"
                            | "local.file.edit"
                            | "local.git.query"
                            | "local.search.aggregate"
                            | "local.image.read"
                            | "local.tool-result.read"
                    )
                });
            }
        }
        let verified_read_roots =
            self.compute_worker_verified_read_roots(plan, workspace_id, &execution_root);
        let external_non_protected_reads = !read_only
            && permissions == RuntimePermissionTranslator::FullAccess
            && !self.is_managed_bot_workspace(
                workspace_id,
                plan["originWorkspacePath"]
                    .as_str()
                    .map(Path::new)
                    .or(Some(execution_root.as_path())),
            );
        Ok(WorkerExecutionPlan {
            driver,
            workspace_id: workspace_id.to_owned(),
            session_id: session_id.to_owned(),
            plan_id,
            epoch,
            generation,
            matter_id: origin["matterId"].as_str().map(str::to_owned),
            read_only,
            is_worktree,
            repair,
            execution_root,
            worktree_id,
            access,
            policy,
            permissions,
            allowlist,
            verified_read_roots,
            external_non_protected_reads,
        })
    }

    pub(super) fn latest_worker_cancel_reason(
        &self,
        plan_id: &str,
        plan: &Value,
    ) -> Option<String> {
        self.read_plan(plan_id)
            .ok()
            .and_then(|p| {
                p["delegationOrigin"]["cancellation"]["reason"]
                    .as_str()
                    .map(str::to_owned)
            })
            .or_else(|| {
                plan["delegationOrigin"]["cancellation"]["reason"]
                    .as_str()
                    .map(str::to_owned)
            })
    }

    /// Unified task-progress counter refresh on terminal exit.
    pub(super) fn refresh_terminal_task_progress(updated: &mut Value, final_status: &str) {
        if final_status == "interrupted" {
            return;
        }
        if let Some(tasks) = updated["tasks"].as_array_mut() {
            for t in tasks.iter_mut() {
                if !matches!(
                    t["status"].as_str(),
                    Some("completed" | "cancelled" | "failed")
                ) {
                    t["status"] = json!(final_status);
                }
            }
            let total = tasks.len();
            let completed = tasks.iter().filter(|t| t["status"] == "completed").count();
            let failed = tasks.iter().filter(|t| t["status"] == "failed").count();
            let blocked = tasks.iter().filter(|t| t["status"] == "blocked").count();
            updated["progress"] = json!({
                "total": total,
                "completed": completed,
                "failed": failed,
                "blocked": blocked,
                "percent": (completed * 100).checked_div(total).unwrap_or(0),
            });
        }
    }

    /// Unified terminal failure/interruption diagnostic recorder for BOTH
    /// built-in and external worker episodes.
    pub(super) fn apply_worker_terminal_failure(
        updated: &mut Value,
        outcome: &mut EpisodeOutcome,
        final_status: &str,
        delivery_failure: Option<(&str, String)>,
        at: &str,
    ) {
        if final_status != "failed" {
            if let Some(reason_code) = outcome.stop["failureReasonCode"]
                .as_str()
                .filter(|s| !s.is_empty())
            {
                updated["failure"] = json!({
                    "code": reason_code,
                    "at": at,
                    "diagnostic": {
                        "failureStage": outcome.stop["failureStage"].as_str().unwrap_or("execution"),
                        "failureReasonCode": reason_code,
                        "deliveryReasonCode": reason_code,
                    },
                });
            }
            return;
        }
        let denial = outcome.stop["workerDiagnostic"]["permissionDenials"][0]["denial"].clone();
        let permission_failure = delivery_failure
            .as_ref()
            .is_some_and(|(code, _)| *code == "artifact_invalid")
            && denial["denialReasonCode"].is_string()
            && updated["delegationOrigin"]["diffSummary"]["filesChanged"].as_u64() == Some(0);
        let (mut err_code, mut detail) = delivery_failure
            .map(|(code, detail)| (code.to_owned(), detail))
            .unwrap_or_else(|| {
                (
                    outcome.stop["error"]
                        .as_str()
                        .unwrap_or("WORKER_FAILED")
                        .to_owned(),
                    outcome.failure_detail.clone().unwrap_or_else(|| {
                        "The delegated task ended before the host could confirm completion."
                            .to_owned()
                    }),
                )
            });
        if permission_failure {
            err_code = "permission_denied".to_owned();
            detail = format!(
                "The worker could not deliver after the host denied {} ({}).",
                denial["deniedTool"].as_str().unwrap_or("external_tool"),
                denial["denialReasonCode"]
                    .as_str()
                    .unwrap_or("permission_denied"),
            );
        }
        if outcome.status == "completed" {
            outcome.status = "failed";
            outcome.stop["status"] = json!("failed");
            outcome.stop["error"] = json!(err_code);
            outcome.failure_detail = Some(detail.clone());
        }
        updated["delegationOrigin"]["error"] = json!(err_code);
        updated["delegationOrigin"]["errorDetail"] = json!(detail.clone());
        updated["failure"] = json!({
            "code": err_code,
            "message": detail,
            "at": at,
            "diagnostic": {
                "failureStage": outcome.stop["failureStage"].as_str().unwrap_or("execution"),
                "deliveryReasonCode": outcome.stop["failureReasonCode"],
                "deliveryReportBytes": outcome.stop["deliveryReportBytes"],
                "workerDenial": if permission_failure { denial } else { Value::Null },
            },
        });
    }
}

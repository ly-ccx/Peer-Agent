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
        ControlCall::Orchestration { tool, arguments } => {
            if tool.orchestration_capability().is_none() {
                return Err(ControlError::UnsupportedMethod);
            }
            (tool.wire_name(), arguments.clone())
        }
        ControlCall::WorkspaceRead {
            path,
            start_line,
            end_line,
        } => {
            let mut arguments = json!({"path": path});
            if let Some(start_line) = start_line {
                arguments["start_line"] = json!(start_line);
            }
            if let Some(end_line) = end_line {
                arguments["end_line"] = json!(end_line);
            }
            ("peer_control_workspace_read", arguments)
        }
        ControlCall::WorkspaceList { path } => {
            ("peer_control_workspace_list", json!({"path": path}))
        }
        ControlCall::WorkspaceSearch {
            path,
            query,
            case_sensitive,
            max_results,
        } => {
            let mut arguments = json!({"path": path, "query": query});
            if let Some(cs) = case_sensitive {
                arguments["case_sensitive"] = json!(cs);
            }
            if let Some(max) = max_results {
                arguments["max_results"] = json!(max);
            }
            ("peer_control_workspace_search", arguments)
        }
        ControlCall::GitQuery { arguments } => ("peer_control_git_query", arguments.clone()),
        ControlCall::ReadOnlyExec { command, cwd } => {
            let mut arguments = json!({"command": command});
            if let Some(cwd) = cwd {
                arguments["cwd"] = json!(cwd);
            }
            ("peer_control_readonly_exec", arguments)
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
        ControlCall::MatterList {
            include_closed,
            limit,
        } => (
            "peer_control_matter_list",
            json!({"includeClosed": include_closed, "limit": limit}),
        ),
        ControlCall::MatterRead {
            matter_id,
            run_id,
            after_seq,
            limit,
            include_report,
            include_spec,
            report_offset,
            spec_offset,
        } => {
            let mut arguments = json!({
                "matterId": matter_id,
                "afterSeq": after_seq,
                "limit": limit,
                "includeReport": include_report,
                "includeSpec": include_spec,
                "reportOffset": report_offset,
                "specOffset": spec_offset,
            });
            if let Some(run_id) = run_id {
                arguments["runId"] = json!(run_id);
            }
            ("peer_control_matter_read", arguments)
        }
        ControlCall::MatterDiagnostics {
            matter_id,
            run_id,
            limit,
        } => {
            let mut arguments = json!({"limit": limit});
            if let Some(matter_id) = matter_id {
                arguments["matterId"] = json!(matter_id);
            }
            if let Some(run_id) = run_id {
                arguments["runId"] = json!(run_id);
            }
            ("peer_control_matter_diagnostics", arguments)
        }
        ControlCall::MatterDispatch {
            operation_id,
            title,
            worker_title,
            goal,
            done_means,
            spec_body,
            constraints,
            instruction,
            parallel_split,
            subgoal_id,
            task_kind,
            access_mode,
            workspace_binding,
            delivery_contract,
            workspace_mode,
            isolation,
            target_repo,
            base_ref,
            base_sha,
            profile,
            runtime_spec,
        } => {
            let mut arguments = json!({
                "operationId": operation_id,
                "title": title,
                "goal": goal,
                "doneMeans": done_means,
                "specBody": spec_body,
            });
            if !constraints.is_empty() {
                arguments["constraints"] = json!(constraints);
            }
            if let Some(worker_title) = worker_title {
                arguments["workerTitle"] = json!(worker_title);
            }
            if let Some(instruction) = instruction {
                arguments["instruction"] = json!(instruction);
            }
            if let Some(split) = parallel_split {
                arguments["parallel_split"] = json!(split);
            }
            if let Some(subgoal) = subgoal_id {
                arguments["subgoalId"] = json!(subgoal);
            }
            if let Some(value) = task_kind {
                arguments["taskKind"] = json!(value);
            }
            if let Some(value) = access_mode {
                arguments["accessMode"] = json!(value);
            }
            if let Some(value) = workspace_binding {
                arguments["workspaceBinding"] = json!(value);
            }
            if let Some(worker_title) = worker_title {
                arguments["workerTitle"] = json!(worker_title);
            }
            if let Some(value) = delivery_contract {
                arguments["deliveryContract"] = json!(value);
            }
            if let Some(workspace_mode) = workspace_mode {
                arguments["workspaceMode"] = json!(workspace_mode);
            }
            if let Some(isolation) = isolation {
                arguments["isolation"] = json!(isolation);
            }
            if let Some(target_repo) = target_repo {
                arguments["targetRepo"] = json!(target_repo);
            }
            if let Some(base_ref) = base_ref {
                arguments["baseRef"] = json!(base_ref);
            }
            if let Some(base_sha) = base_sha {
                arguments["baseSha"] = json!(base_sha);
            }
            if let Some(profile) = profile {
                arguments["profile"] = json!(profile);
            }
            if let Some(runtime_spec) = runtime_spec {
                arguments["runtimeSpec"] = json!(runtime_spec);
            }
            ("peer_control_matter_dispatch", arguments)
        }
        ControlCall::MatterPost {
            matter_id,
            run_id,
            kind,
            body,
            operation_id,
            expected_revision,
            detail_markdown,
            blocking,
            reply_to,
            must_fix,
            options,
            recommended,
        } => {
            let mut arguments = json!({
                "matterId": matter_id,
                "kind": kind,
                "body": body,
                "operationId": operation_id,
            });
            if let Some(run_id) = run_id {
                arguments["runId"] = json!(run_id);
            }
            if let Some(expected_revision) = expected_revision {
                arguments["expectedRevision"] = json!(expected_revision);
            }
            if let Some(detail_markdown) = detail_markdown {
                arguments["detailMarkdown"] = json!(detail_markdown);
            }
            if let Some(blocking) = blocking {
                arguments["blocking"] = json!(blocking);
            }
            if let Some(reply_to) = reply_to {
                arguments["replyTo"] = json!(reply_to);
            }
            if !must_fix.is_empty() {
                arguments["mustFix"] = json!(must_fix);
            }
            if !options.is_empty() {
                arguments["options"] = json!(options);
            }
            if let Some(recommended) = recommended {
                arguments["recommended"] = json!(recommended);
            }
            ("peer_control_matter_post", arguments)
        }
        ControlCall::MatterSubmit {
            matter_id,
            run_id,
            short_summary,
            report_body,
            operation_id,
            allow_uncommitted,
        } => (
            "peer_control_matter_submit",
            json!({"matterId": matter_id, "runId": run_id, "shortSummary": short_summary, "reportBody": report_body, "operationId": operation_id, "allowUncommitted": allow_uncommitted}),
        ),
        ControlCall::CommitTaskChanges {
            paths,
            all,
            message,
        } => {
            let mut arguments = json!({"message": message});
            if !paths.is_empty() {
                arguments["paths"] = json!(paths);
            }
            if *all {
                arguments["all"] = json!(true);
            }
            ("commit_task_changes", arguments)
        }
        ControlCall::MatterCancel {
            matter_id,
            operation_id,
            reason,
            scope,
            expected_revision,
            cleanup_worktree,
            force,
        } => {
            let mut arguments = json!({
                "matterId": matter_id,
                "operationId": operation_id,
                "reason": reason,
                "scope": scope,
                "cleanupWorktree": cleanup_worktree,
                "force": force,
            });
            if let Some(expected_revision) = expected_revision {
                arguments["expectedRevision"] = json!(expected_revision);
            }
            ("peer_control_matter_cancel", arguments)
        }
        ControlCall::MatterResolve {
            matter_id,
            operation_id,
            expected_revision,
            outcome,
            summary,
            cleanup_worktree,
            candidate,
        } => {
            let mut candidate = candidate.clone();
            candidate.extend([
                ("matterId".into(), json!(matter_id)),
                ("operationId".into(), json!(operation_id)),
                ("expectedRevision".into(), json!(expected_revision)),
                ("outcome".into(), json!(outcome)),
                ("summary".into(), json!(summary)),
                ("cleanupWorktree".into(), json!(cleanup_worktree)),
            ]);
            ("peer_control_matter_resolve", Value::Object(candidate))
        }
        ControlCall::MatterHandoffRun {
            matter_id,
            operation_id,
            worker_title,
            brief,
            delivery_contract,
            upgrade_to_write,
            target_runtime,
        } => {
            let mut arguments = json!({
                "matterId": matter_id,
                "operationId": operation_id,
                "brief": brief,
            });
            if let Some(worker_title) = worker_title {
                arguments["workerTitle"] = json!(worker_title);
            }
            if let Some(value) = delivery_contract {
                arguments["deliveryContract"] = json!(value);
            }
            if let Some(value) = upgrade_to_write {
                arguments["upgradeToWrite"] = value.clone();
            }
            if let Some(target_runtime) = target_runtime {
                arguments["targetRuntime"] = json!(target_runtime);
            }
            ("peer_control_matter_handoff_run", arguments)
        }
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
            limit,
            before_seq,
        } => {
            let mut arguments = if let Some(id) = workspace_id {
                json!({"workspaceId": id})
            } else if let Some(name) = display_name {
                json!({"displayName": name})
            } else {
                return Err(ControlError::InvalidArguments);
            };
            arguments["limit"] = json!(limit);
            if let Some(before_seq) = before_seq {
                arguments["beforeSeq"] = json!(before_seq);
            }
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
            ControlTool::WorkspaceList => Some("local.peer_control.workspace_list"),
            ControlTool::WorkspaceSearch => Some("local.peer_control.workspace_search"),
            ControlTool::GitQuery => Some("local.peer_control.git_query"),
            ControlTool::ReadOnlyExec => Some("local.peer_control.readonly_exec"),
            ControlTool::MemoryRead => Some("local.peer_control.memory_read"),
            ControlTool::MemoryPropose => Some("local.peer_control.memory_propose"),
            ControlTool::MatterUpdate => Some("local.peer_control.matter_progress"),
            ControlTool::MatterList => Some("local.peer_control.matter_list"),
            ControlTool::MatterRead => Some("local.peer_control.matter_read"),
            ControlTool::MatterDiagnostics => Some("local.peer_control.matter_diagnostics"),
            ControlTool::MatterDispatch => Some("local.peer_control.matter_dispatch"),
            ControlTool::MatterPost => Some("local.peer_control.matter_post"),
            ControlTool::MatterSubmit => Some("local.peer_control.matter_submit"),
            ControlTool::CommitTaskChanges => Some(peer_store::vault_rules::TASK_COMMIT_CAPABILITY),
            ControlTool::MatterCancel => Some("local.peer_control.matter_cancel"),
            ControlTool::MatterResolve => Some("local.peer_control.matter_resolve"),
            ControlTool::MatterHandoffRun => Some("local.peer_control.matter_handoff_run"),
            ControlTool::GlobalBotsList => Some("local.peer_control.global_bots_list"),
            ControlTool::GlobalBotInspect => Some("local.peer_control.global_bot_inspect"),
            ControlTool::GlobalBotCreate => Some("local.peer_control.global_bot_create"),
            ControlTool::InterBotMail => Some("local.peer_control.inter_bot_mail"),
            ControlTool::RoutineManage => Some("local.peer_control.routine_manage"),
            ControlTool::BrowserUse => None,
            tool => tool.orchestration_capability(),
        })
        .map(str::to_owned)
        .collect()
}

pub struct ControlBroker {
    sender: mpsc::Sender<Request>,
    received: Mutex<mpsc::Receiver<Request>>,
    project_output: fn(&ControlCall, Value) -> Value,
}

struct Request {
    workspace_id: String,
    matter_id: Option<String>,
    run_id: String,
    call: ControlCall,
    cancel: CancellationToken,
    reply: oneshot::Sender<Result<ControlResult, ControlError>>,
}

impl Default for ControlBroker {
    fn default() -> Self {
        Self::new(|_, output| output)
    }
}

impl ControlBroker {
    pub fn new(project_output: fn(&ControlCall, Value) -> Value) -> Self {
        let (sender, received) = mpsc::channel(8);
        Self {
            sender,
            received: Mutex::new(received),
            project_output,
        }
    }
}

fn dispatch_actionable_hint(code: &str) -> Option<&'static str> {
    match code {
        "active_dispatch" => Some(
            "An active dispatch slot already exists for this turn and target. Pass parallel_split=true or a distinct subgoalId to launch another independent read-only investigation in the same turn.",
        ),
        "HANDOFF_BLOCKED_ACTIVE_RUN" => Some(
            "An active Run is still executing on this Matter. Wait for it to settle or cancel it via matter_cancel before handing off.",
        ),
        "HANDOFF_BLOCKED_UNKNOWN_OUTCOME" => Some(
            "The previous Run ended with an unknown execution outcome. Reconcile or inspect its record before starting a handoff.",
        ),
        "HANDOFF_BLOCKED_WORKTREE_UNSETTLED" => Some(
            "The bound managed worktree has uncommitted or unsettled changes. Commit or resolve them before handing off.",
        ),
        "HANDOFF_RUNTIME_UNCHANGED" => Some(
            "The target runtime instance and model match the existing Run. Select a different runtime or continue the current Run.",
        ),
        "SETTLEMENT_PENDING" => Some(
            "A pending decision or unsettled dispatch intent blocks new execution on this Matter. Resolve or wait for settlement first.",
        ),
        "EXECUTION_CONFLICT" => Some(
            "Another Run with conflicting write/review scope is active or has an unknown outcome on this Matter. Wait for it to finish or switch to a read-only investigation.",
        ),
        "MATTER_TARGET_FROZEN" => Some(
            "Creating a new Matter is not allowed in this non-user/frozen turn context. Reply on the existing Matter or wait for a user turn.",
        ),
        "runtime_control_empty" => Some(
            "No authorized control tools are available for this role and permission tier. Check permissions or engine configuration.",
        ),
        "runtime_control_approval_unavailable" => Some(
            "The selected engine cannot safely forward approval prompts. Check engine settings or select a supported engine.",
        ),
        "runtime_control_mcp_unavailable" | "runtime_control_unavailable" => Some(
            "The selected engine has no working peer_control MCP connection. Check engine configuration and connectivity.",
        ),
        _ => None,
    }
}

fn classify_host_error(code: &str) -> (&'static str, bool, &'static str) {
    match code {
        "UNCOMMITTED_WORKTREE_CHANGES" => (
            "preflight",
            true,
            "The isolated code_patch worktree has uncommitted changes. Run \"$PEER_CLI_BIN\" matter commit --all --message \"<summary>\" --json (or --paths <p1,p2>) before calling matter submit, or pass --allow-uncommitted only when intentionally leaving changes uncommitted.",
        ),
        "write_scope_changed" | "worktree_identity_mismatch" | "runtime_scope_mismatch" => (
            "worktree_resolve",
            false,
            "Bound workspace or worktree scope changed or did not match. Inspect via matter_diagnostics before retrying.",
        ),
        "worktree_git_operation_pending" => (
            "preflight",
            true,
            "Another Git operation or index lock is active on the worktree. Wait briefly and retry.",
        ),
        "worktree_git_index_not_empty" => (
            "git_stage",
            false,
            "The worktree Git index already has staged entries. Inspect git status via git_query before committing.",
        ),
        "worktree_git_candidate_changed" => (
            "git_commit_exec",
            true,
            "Tracked files changed during commit preparation. Re-run commit_task_changes once edits settle.",
        ),
        "worktree_git_candidate_unavailable"
        | "worktree_git_index_unavailable"
        | "worktree_git_object_publish_failed" => (
            "git_commit_exec",
            false,
            "Managed Git commit failed while staging or publishing Git objects. Call matter_diagnostics to inspect exact Git exit code and stderr.",
        ),
        "lifecycle_hook_denied"
        | "runtime_approval_unavailable"
        | "permission_policy_changed"
        | "permission_denied"
        | "permission_grant_invalid"
        | "PERMISSION_DENIED" => (
            "approval_gate",
            false,
            "Authorization or safety hook denied this tool call. Inspect policy rules via matter_diagnostics.",
        ),
        "execution_outcome_unknown" => (
            "receipt_settle",
            false,
            "The host could not confirm whether the write settled. Call matter_diagnostics to inspect git HEAD and worktree state before retrying.",
        ),
        "tool_arguments_invalid" | "INVALID_ARGUMENTS" => (
            "preflight",
            false,
            "Check tool arguments (paths, message, or target identifiers) and retry with valid inputs.",
        ),
        _ => (
            "preflight",
            false,
            "Host rejected or failed the operation. Call matter_diagnostics with this operationId for full redacted details.",
        ),
    }
}

#[async_trait::async_trait]
impl PeerControlHost for ControlBroker {
    async fn dispatch(
        &self,
        scope: &McpScopeSpec,
        call: ControlCall,
        cancel: &CancellationToken,
    ) -> Result<ControlResult, ControlError> {
        let (reply, answer) = oneshot::channel();
        self.sender
            .try_send(Request {
                workspace_id: scope.workspace_id.clone(),
                matter_id: scope.matter_id.clone(),
                run_id: scope.run_id.clone(),
                call,
                reply,
                cancel: cancel.clone(),
            })
            .map_err(|_| ControlError::HostUnavailable)?;
        answer.await.map_err(|_| ControlError::HostUnavailable)?
    }

    fn audit(&self, event: ControlAuditEvent<'_>) {
        if matches!(
            event.code,
            "INVALID_ENVELOPE" | "INVALID_META" | "INVALID_ARGUMENTS"
        ) {
            let tool = event.tool.map_or("-", ControlTool::wire_name);
            crate::diagnostics::stderr_line(format_args!(
                "peer_control tool={tool} code={}",
                event.code
            ));
        }
    }
}

impl ControlBroker {
    pub async fn drive<T>(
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
                    let result = Box::pin(request.execute(tools, self.project_output)).await;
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
        project_output: fn(&ControlCall, Value) -> Value,
    ) -> Result<ControlResult, ControlError> {
        if self.cancel.is_cancelled() || self.reply.is_closed() {
            return Err(ControlError::ScopeRevoked);
        }
        let (name, arguments) = control_model_call(&self.call)?;
        let id = format!("mcp-{}", uuid::Uuid::new_v4());
        let data_home = tools.data_home().to_path_buf();
        let exec_res = Box::pin(tools.execute_control_with_id(
            id.clone(),
            ModelToolCall {
                name: name.into(),
                arguments,
                native_chat: None,
            },
        ))
        .await;
        let mut result = match exec_res {
            Ok(result) => result,
            Err(error) => {
                let (stage, retryable, hint) = classify_host_error(error.0);
                let redacted_cause = peer_store::matter::diagnostics::redact_diagnostic_text(
                    &format!("host preflight/execution error: {}", error.0),
                );
                peer_store::matter::diagnostics::append_fail_open(
                    &data_home,
                    &peer_store::matter::diagnostics::DiagnosticRecord {
                        ts: peer_store::matter::diagnostics::now_rfc3339(),
                        workspace_id: self.workspace_id.clone(),
                        operation_id: id.clone(),
                        matter_id: self.matter_id.clone(),
                        run_id: (!self.run_id.is_empty()).then(|| self.run_id.clone()),
                        tool: name.into(),
                        stage: stage.into(),
                        error_code: error.0.into(),
                        exit_code: None,
                        redacted_cause: redacted_cause.clone(),
                        retryable,
                        actionable_hint: hint.into(),
                    },
                );
                match error.0 {
                    crate::sandbox_runtime::POST_HOOK_BLOCKED => {
                        return Err(ControlError::PostHookBlocked);
                    }
                    "lifecycle_hook_denied"
                    | "runtime_approval_unavailable"
                    | "permission_policy_changed"
                    | "permission_denied"
                    | "permission_grant_invalid" => {
                        return Err(ControlError::PolicyBlocked);
                    }
                    "CANCELLED" | "runtime_authority_changed" => {
                        return Err(ControlError::ScopeRevoked);
                    }
                    "execution_outcome_unknown" => {
                        return Err(ControlError::OutcomeUnknown);
                    }
                    _ if matches!(
                        self.call,
                        ControlCall::CommitTaskChanges { .. }
                            | ControlCall::MatterList { .. }
                            | ControlCall::MatterRead { .. }
                            | ControlCall::MatterDiagnostics { .. }
                            | ControlCall::MatterDispatch { .. }
                            | ControlCall::MatterPost { .. }
                            | ControlCall::MatterSubmit { .. }
                            | ControlCall::MatterCancel { .. }
                            | ControlCall::MatterResolve { .. }
                            | ControlCall::MatterHandoffRun { .. }
                    ) =>
                    {
                        return Ok(ControlResult::HostResult(json!({
                            "ok": false,
                            "operationId": id,
                            "matterId": self.matter_id,
                            "runId": (!self.run_id.is_empty()).then_some(&self.run_id),
                            "stage": stage,
                            "errorCode": error.0,
                            "code": error.0,
                            "reason": error.0,
                            "error": error.0,
                            "exitCode": Value::Null,
                            "redactedStderrOrCause": redacted_cause,
                            "retryable": retryable,
                            "actionableHint": hint,
                            "effect": "not_dispatched",
                        })));
                    }
                    _ => return Err(ControlError::HostExecutionFailed),
                }
            }
        };
        if result.result["evidence"]["postHook"]["decision"] == "deny" {
            return Ok(ControlResult::HostResult(json!({
                "ok":false,
                "error":"POST_HOOK_BLOCKED",
                "message":"The host completed the tool but withheld its output after a safety check.",
                "evidenceRef":result.evidence_ref,
            })));
        }
        match result.result["status"].as_str() {
            Some("success") => {}
            Some("denied") => {
                let reason = result.result["error"]["message"]
                    .as_str()
                    .or_else(|| result.result["error"]["code"].as_str())
                    .unwrap_or("permission_denied");
                peer_store::matter::diagnostics::append_fail_open(
                    &data_home,
                    &peer_store::matter::diagnostics::DiagnosticRecord {
                        ts: peer_store::matter::diagnostics::now_rfc3339(),
                        workspace_id: self.workspace_id.clone(),
                        operation_id: id.clone(),
                        matter_id: self.matter_id.clone(),
                        run_id: (!self.run_id.is_empty()).then(|| self.run_id.clone()),
                        tool: name.into(),
                        stage: "approval_gate".into(),
                        error_code: "PERMISSION_DENIED".into(),
                        exit_code: None,
                        redacted_cause: peer_store::matter::diagnostics::redact_diagnostic_text(
                            reason,
                        ),
                        retryable: false,
                        actionable_hint:
                            "Tool call was denied by local permission policy or approval gate."
                                .into(),
                    },
                );
                return Err(ControlError::HostDenied);
            }
            Some("failed")
                if matches!(
                    self.call,
                    ControlCall::Orchestration { .. }
                        | ControlCall::MatterList { .. }
                        | ControlCall::MatterRead { .. }
                        | ControlCall::MatterDiagnostics { .. }
                        | ControlCall::MatterDispatch { .. }
                        | ControlCall::MatterPost { .. }
                        | ControlCall::MatterSubmit { .. }
                        | ControlCall::CommitTaskChanges { .. }
                        | ControlCall::MatterCancel { .. }
                        | ControlCall::MatterResolve { .. }
                        | ControlCall::MatterHandoffRun { .. }
                ) =>
            {
                if let Some(code) = result.result["error"]["code"].as_str() {
                    let output = &result.result["output"];
                    let (default_stage, default_retryable, default_hint) =
                        classify_host_error(code);
                    let stage = output["stage"].as_str().unwrap_or(default_stage).to_owned();
                    let exit_code = output["exitCode"].as_i64().map(|v| v as i32);
                    let redacted_cause = output["redactedStderrOrCause"]
                        .as_str()
                        .or_else(|| result.result["error"]["message"].as_str())
                        .map(peer_store::matter::diagnostics::redact_diagnostic_text)
                        .unwrap_or_else(|| format!("operation failed: {code}"));
                    let retryable = output["retryable"].as_bool().unwrap_or(default_retryable);
                    let actionable_hint = output["actionableHint"]
                        .as_str()
                        .or_else(|| dispatch_actionable_hint(code))
                        .unwrap_or(default_hint)
                        .to_owned();
                    let op_id = output["operationId"]
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| id.clone());
                    if output["diagnosticsRecorded"].as_bool() != Some(true) {
                        peer_store::matter::diagnostics::append_fail_open(
                            &data_home,
                            &peer_store::matter::diagnostics::DiagnosticRecord {
                                ts: peer_store::matter::diagnostics::now_rfc3339(),
                                workspace_id: self.workspace_id.clone(),
                                operation_id: op_id.clone(),
                                matter_id: self.matter_id.clone(),
                                run_id: (!self.run_id.is_empty()).then(|| self.run_id.clone()),
                                tool: name.into(),
                                stage: stage.clone(),
                                error_code: code.into(),
                                exit_code,
                                redacted_cause: redacted_cause.clone(),
                                retryable,
                                actionable_hint: actionable_hint.clone(),
                            },
                        );
                    }
                    let mut failure = json!({
                        "ok": false,
                        "operationId": op_id,
                        "matterId": self.matter_id,
                        "runId": (!self.run_id.is_empty()).then_some(&self.run_id),
                        "stage": stage,
                        "errorCode": code,
                        "code": code,
                        "reason": code,
                        "error": code,
                        "exitCode": exit_code,
                        "redactedStderrOrCause": redacted_cause,
                        "retryable": retryable,
                        "actionableHint": actionable_hint,
                        "evidenceRef": result.evidence_ref,
                    });
                    failure["effect"] = json!(match result.result["evidence"]["dispatchOutcome"]
                        .as_str()
                    {
                        Some("not_dispatched") => "not_dispatched",
                        Some("unknown") => "outcome_unknown",
                        _ => "failed",
                    });
                    if matches!(&self.call,ControlCall::Orchestration{tool,..} if tool.is_group()) {
                        failure["details"] = json!({"causeCode":code});
                        peer_protocol::orchestration::group::copy_details(
                            code,
                            &result.result["output"]["details"],
                            &mut failure["details"],
                        );
                    }
                    if matches!(code, "PROFILE_UNAVAILABLE" | "PERMISSION_DENIED") {
                        let details = &result.result["output"]["details"];
                        if matches!(
                            details["causeCode"].as_str(),
                            Some(
                                "PROFILE_SELECTION_REQUIRED"
                                    | "PROFILE_NOT_READY"
                                    | "PROFILE_NOT_FOUND"
                                    | "ROSTER_EDIT_DISABLED"
                            )
                        ) {
                            failure["details"] = details.clone();
                            failure["effect"] = json!("not_dispatched");
                        }
                    }
                    if matches!(self.call, ControlCall::MatterDispatch { .. })
                        && matches!(
                            code,
                            "TARGET_REPO_REQUIRED"
                                | "WORKTREE_REQUIRES_GIT_REPO"
                                | "INVALID_TARGET_REPO"
                                | "WORKTREE_ADMISSION_REJECTED"
                                | "WORKSPACE_WRITE_LOCKED"
                        )
                    {
                        let output = &result.result["output"];
                        failure["message"] = json!(
                            "Check the authorized repository and workspace isolation before retrying."
                        );
                        for field in ["field", "reasonCode", "candidateRepos", "effect"] {
                            if let Some(value) = output.get(field) {
                                failure[field] = value.clone();
                            }
                        }
                    }
                    return Ok(ControlResult::HostResult(failure));
                }
                return Err(ControlError::HostExecutionFailed);
            }
            _ => return Err(ControlError::HostExecutionFailed),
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
            _ => {
                let output =
                    project_output(&self.call, std::mem::take(&mut result.result["output"]));
                Ok(ControlResult::HostResult(
                    json!({"output": output,"evidenceRef":result.evidence_ref}),
                ))
            }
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
            group_principal: None,
            bot_id: "bot".into(),
            workspace_id: "workspace".into(),
            run_id: "run".into(),
            attempt_id: "try".into(),
            instance_id: "engine".into(),
            role: crate::harness::HarnessRole::Direct,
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

#[test]
fn r41_dispatch_actionable_hints_cover_all_blockers() {
    for code in [
        "active_dispatch",
        "HANDOFF_BLOCKED_ACTIVE_RUN",
        "HANDOFF_BLOCKED_UNKNOWN_OUTCOME",
        "HANDOFF_BLOCKED_WORKTREE_UNSETTLED",
        "HANDOFF_RUNTIME_UNCHANGED",
        "SETTLEMENT_PENDING",
        "EXECUTION_CONFLICT",
        "MATTER_TARGET_FROZEN",
        "runtime_control_empty",
        "runtime_control_approval_unavailable",
        "runtime_control_mcp_unavailable",
    ] {
        assert!(
            dispatch_actionable_hint(code).is_some_and(|h| !h.is_empty()),
            "missing hint for {code}"
        );
    }
}

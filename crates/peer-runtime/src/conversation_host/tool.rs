//! Durable intent precedes effects; only actual Provider outcomes and local
//! decisions become canonical Tool Result/Grant/Evidence facts.
use super::*;
use crate::{
    capability::ProviderPermission,
    input_diagnostic::{InputDiagnostic, PrepareError},
    providers::{EffectOutcome, interaction},
    sandbox_runtime::{HookPhase, LifecycleIdentity, RuntimeSandboxFacade},
    tool_result_content::{ArchivePolicy, publish_tool_output},
    turn_loop::ToolStep,
};
use peer_protocol::{ConversationDispatchPhase, ConversationPendingTool, ExecutionResourceScope};
use peer_store::HostToolEvidence;
use sha2::{Digest, Sha256};

pub(super) fn verifier_observation(
    capability: &str,
    args: &Value,
    outcome: &EffectOutcome,
) -> Result<Option<String>, HostError> {
    if outcome.status != "success" || outcome.not_dispatched || !outcome.ended {
        return Ok(None);
    }
    let facts = Value::Array(vec![
        Value::from(capability),
        args.clone(),
        outcome.output.clone(),
    ]);
    peer_protocol::JsonIdentityDomain::VerifierObservation
        .fingerprint(facts)
        .map(Some)
        .map_err(|_| HostError("readonly_evidence_invalid"))
}

struct UnpreparedRejection<'a> {
    code: &'static str,
    risk_error: Option<&'static str>,
    message: Option<&'a str>,
    input: Option<InputDiagnostic>,
}

impl UnpreparedRejection<'_> {
    fn new(code: &'static str) -> Self {
        Self {
            code,
            risk_error: None,
            message: None,
            input: None,
        }
    }

    fn invalid_input(input: InputDiagnostic) -> Self {
        let code = input.code;
        Self {
            input: Some(input),
            ..Self::new(code)
        }
    }

    fn tool_error(&self) -> Value {
        if super::tool_security::hard_denial(self.code) {
            return json!({
                "code": self.code,
                "message": "Policy blocked this target or sensitive input. Do not retry the same request. Report the blocker if no authorized alternative exists.",
                "recoverable": false
            });
        }
        self.input.as_ref().map_or_else(
            || json!({"code":self.code,"message":self.message.unwrap_or(self.code),"recoverable":true}),
            InputDiagnostic::tool_error,
        )
    }
}

pub(super) struct ToolSettlement {
    retain_live_output: bool,
    name: String,
    capability: String,
    call_id: String,
    dispatch: String,
    message_id: String,
    args: Value,
    write_scope: Option<Value>,
    scopes: Vec<peer_protocol::ExecutionResourceScope>,
    approval_flags: (bool, bool, bool, Option<&'static str>),
    grant: ToolGrant,
    hook: hooks::Hooks,
    evidence: Option<Value>,
    progress: Option<crate::providers::ProviderProgress>,
    kind: crate::providers::ToolOutputKind,
    is_user_input: bool,
    input_unavailable: bool,
}

impl Host<'_> {
    fn commit_tool_patch(
        &self,
        phase: &str,
        call: &str,
        source: &HistorySnapshot,
        message: &str,
        patch: &Value,
    ) -> Result<HistorySnapshot, HostError> {
        let at = now();
        let commit = if self.browser_dispatch {
            self.store
                .commit_browser_dispatch_terminal(source, message, patch, &at)
        } else {
            self.store
                .commit_execution_terminal(source, message, patch, &at, None)
        }
        .inspect_err(|error| {
            let digest = Sha256::digest(call.as_bytes());
            crate::diagnostics::stderr_line(format_args!(
                "{} host=conversation phase={phase} call_hash={:x}",
                error.code(),
                u64::from_be_bytes(digest[..8].try_into().unwrap())
            ));
        })?;
        Ok(commit.snapshot)
    }

    pub(super) async fn tool(
        &mut self,
        call: ModelToolCall,
        retain_live_output: bool,
    ) -> Result<ToolStep, HostError> {
        self.check_delegated_action_gate()?;
        self.admit_worker_checkout()?;
        self.source_current()?;
        if let Some(worker) = &mut self.worker {
            worker.admit_tool()?;
        }
        self.reap_background_shells(true).await?;
        if self.surface == ExecutionSurface::DirectTurn
            && matches!(
                call.name.as_str(),
                "escalate_worker_question" | "message_session" | "cancel_session"
            )
            && crate::parent_coordination::coordination_payload_sensitive(&call.arguments)
        {
            let capability = self
                .projection
                .capability(&call.name)
                .unwrap_or("local.unprojected")
                .to_owned();
            return self
                .deny_unprepared_tool(
                    &call.name,
                    &capability,
                    json!({}),
                    UnpreparedRejection::new(crate::parent_coordination::SENSITIVE),
                )
                .await;
        }
        let raw_args_for_automation = (self.worker.is_none() && self.automation_policy.is_some())
            .then(|| call.arguments.clone());
        let projection = self
            .worker
            .as_ref()
            .map_or(&self.projection, |worker| &worker.projection);
        let delegated_args = projection
            .has_capability(interaction::PARENT_QUESTION_CAPABILITY)
            .then(|| call.arguments.clone());
        // A delegated verifier may correct an argument mistake inside its bounded
        // run. These rejections happen before any intent, grant or dispatch
        // exists; policy, admission and capability rejections stay terminal
        // (ADR 137 D3).
        let verification_args = (self.surface == ExecutionSurface::DelegatedVerification)
            .then(|| call.arguments.clone());
        let unprojected_detail = delegated_args.as_ref().map(|_| {
            let names = projection.tool_names();
            if names.is_empty() {
                format!(
                    "Tool `{}` is not projected in this session (no tools are projected).",
                    call.name
                )
            } else {
                format!(
                    "Tool `{}` is not projected in this session. Available projected tools: {}. Do not retry unprojected tool names; use only the projected tools or report the missing capability.",
                    call.name,
                    names.join(", ")
                )
            }
        });
        let coordination = projection
            .capability(&call.name)
            .filter(|capability| interaction::is_parent_coordination(capability))
            .map(str::to_owned);
        if matches!(call.name.as_str(), "notify_parent" | "request_parent_input")
            && crate::parent_coordination::coordination_payload_sensitive(&call.arguments)
        {
            return self
                .deny_unprepared_tool(
                    &call.name,
                    coordination.as_deref().unwrap_or("local.unprojected"),
                    json!({}),
                    UnpreparedRejection::new(crate::parent_coordination::SENSITIVE),
                )
                .await;
        }
        let effect = match self.providers.prepare_with_diagnostic(
            projection,
            &call.name,
            call.arguments.clone(),
            &self.workspace,
            &self.home,
        ) {
            Ok(effect) => effect,
            Err(error) if super::tool_security::hard_denial(error.error.0) => {
                let capability = projection
                    .capability(&call.name)
                    .ok_or(HostError("tool_not_projected"))?
                    .to_owned();
                return self
                    .deny_unprepared_tool(
                        &call.name,
                        &capability,
                        json!({"target":"protected"}),
                        UnpreparedRejection::new(error.error.0),
                    )
                    .await;
            }
            Err(error)
                if raw_args_for_automation.is_some()
                    && matches!(error.error.0, "privileged_command" | "destructive_command")
                    && self.projection.capability(&call.name) == Some("local.shell.exec") =>
            {
                return self
                    .deny_unprepared_tool(
                        &call.name,
                        "local.shell.exec",
                        raw_args_for_automation.expect("checked raw_args_for_automation"),
                        UnpreparedRejection {
                            risk_error: Some(error.error.0),
                            ..UnpreparedRejection::new("automation_high_risk_blocked")
                        },
                    )
                    .await;
            }
            Err(error) if coordination.is_some() => {
                let rejection = error.input.map_or_else(
                    || UnpreparedRejection::new(error.error.0),
                    UnpreparedRejection::invalid_input,
                );
                return self
                    .deny_unprepared_tool(
                        &call.name,
                        coordination.as_deref().unwrap(),
                        json!({}),
                        rejection,
                    )
                    .await;
            }
            Err(PrepareError {
                input: Some(input), ..
            }) => {
                let capability = projection
                    .capability(&call.name)
                    .ok_or(HostError("tool_not_projected"))?
                    .to_owned();
                return self
                    .deny_unprepared_tool(
                        &call.name,
                        &capability,
                        input.arguments_preview(),
                        UnpreparedRejection::invalid_input(input),
                    )
                    .await;
            }
            Err(error)
                if error.error.0 == "tool_not_projected"
                    && delegated_args.is_some()
                    && !call.name.trim().is_empty()
                    && call.name.len() <= 200 =>
            {
                let args = delegated_args.expect("checked delegated_args");
                let capability = projection
                    .capability(&call.name)
                    .unwrap_or("local.unprojected")
                    .to_owned();
                return self
                    .deny_unprepared_tool(
                        &call.name,
                        &capability,
                        args,
                        UnpreparedRejection {
                            message: unprojected_detail.as_deref(),
                            ..UnpreparedRejection::new("tool_not_projected")
                        },
                    )
                    .await;
            }
            Err(error)
                if verification_args.is_some()
                    && matches!(
                        error.error.0,
                        "invalid_line_range"
                            | "invalid_path"
                            | "file_parent_unavailable"
                            | "artifact_invalid"
                            | "git_query_invalid_input"
                            | "git_query_path_limit"
                    )
                    && projection.capability(&call.name).is_some() =>
            {
                let argument_error = error.error.0;
                let args = verification_args.expect("checked verification_args");
                let capability = projection
                    .capability(&call.name)
                    .expect("checked projection")
                    .to_owned();
                let detail = (argument_error == "invalid_line_range").then_some(
                    "`start_line` and `end_line` are 1-based positive integers with `end_line` >= `start_line`; omit both to read the whole file.",
                );
                return self
                    .deny_unprepared_tool(
                        &call.name,
                        &capability,
                        args,
                        UnpreparedRejection {
                            message: detail,
                            ..UnpreparedRejection::new(argument_error)
                        },
                    )
                    .await;
            }
            Err(error) if self.surface == ExecutionSurface::DirectTurn => {
                let capability = projection
                    .capability(&call.name)
                    .unwrap_or("local.unprojected")
                    .to_owned();
                return self
                    .deny_unprepared_tool(
                        &call.name,
                        &capability,
                        json!({}),
                        UnpreparedRejection::new(error.error.0),
                    )
                    .await;
            }
            Err(error) => return Err(error.error),
        };
        let capability = projection
            .capability(&call.name)
            .ok_or(HostError("tool_not_projected"))?
            .to_owned();
        let args = effect.args().clone();
        let scopes = self.governed_effect_scopes(effect.as_ref())?;
        if let Some(reissue) = &self.direct_reissue {
            reissue.verify_intent(
                self.direct_call_id.as_deref().unwrap_or(""),
                &capability,
                &args,
                &scopes,
                self.tool_admission()?,
            )?;
            if self.direct_remote
                || !self
                    .hooks
                    .rules(peer_store::HookPhase::PreToolUse)
                    .is_empty()
            {
                return Err(HostError("project_reissue_scope_changed"));
            }
        }
        let evidence = effect.evidence();
        let kind = effect.output_kind();
        let permission = effect.permission();
        if self.direct_writes_closed
            && matches!(
                permission,
                ProviderPermission::FileWrite
                    | ProviderPermission::ProjectWrite
                    | ProviderPermission::Shell
                    | ProviderPermission::Mcp
            )
        {
            return self
                .deny_unprepared_tool(
                    &call.name,
                    &capability,
                    json!({}),
                    UnpreparedRejection::new("project_handoff_write_admission_closed"),
                )
                .await;
        }
        let is_user_input = permission == ProviderPermission::UserInput;
        let input_unavailable = is_user_input && !self.interactive_user_input;
        let goal_intake = self.observe_goal_intake(permission).await?;
        let progress = effect.progress();
        let risk = effect.risk();
        let diagnostic = effect.read_only_diagnostic();
        let read_path = if self.worker.is_some() {
            effect.confined_read_scope()?
        } else {
            effect.read_scope()?
        }
        .map(|path| (path.to_owned(), effect.read_path_unavailable()));
        let (call_id, dispatch, message_id) = self
            .prepare_tool_intent(
                &call.name,
                &capability,
                &args,
                scopes.iter().map(|s| json!(s)).collect(),
            )
            .await?;
        #[cfg(feature = "test-fixtures")]
        super::fixture_fault(&self.home, "after_prepared");
        let write_scope = effect.write_scope_facts();
        let operation = permission::PermissionCall {
            call: &call_id,
            capability: &capability,
            args: &args,
            tool: &call.name,
            cwd: effect.working_directory(),
            write_scope: write_scope.as_ref(),
            requires_process_approval: effect.requires_process_approval(),
            requires_once_approval: effect.requires_once_approval(),
            requires_scoped_approval: effect.requires_scoped_approval(),
            destructive_review: effect.destructive_review(),
            resource_scopes: &scopes,
        };
        let hook = if self.protected_hook_surface() && !is_user_input {
            self.deterministic_pre_tool(&dispatch, &args, permission, &scopes)
        } else if is_user_input || self.worker.is_some() || goal_intake.denial(&self.home).is_some()
        {
            hooks::Hooks::default()
        } else {
            self.tool_hooks(
                peer_store::HookPhase::PreToolUse,
                operation,
                &dispatch,
                None,
            )
            .await
        };
        if let Some(error) = hook.error
            && !hook.ended_interruption
        {
            return Err(error);
        }
        let read_path = if hook.ended_interruption {
            None
        } else {
            read_path
        };
        let mut grant = self
            .authorize(
                operation,
                permission,
                (risk, diagnostic.as_ref()),
                read_path,
                (hook.decision, hook.error),
                goal_intake,
            )
            .await?;
        if let Some(facts) = &diagnostic {
            grant.facts["diagnostic"] = facts.clone();
        }
        if grant.prompted {
            self.publish(ConversationEvent::PermissionSettled {
                call_id: &call_id,
                granted: grant.facts["granted"] == true,
                reason: grant.facts["reason"].as_str().unwrap_or(""),
            })
            .await?;
        }
        // A real permission fact is canonical before dispatch can be confirmed.
        if grant.facts["granted"] == true {
            self.source_current()?;
            #[cfg(feature = "test-fixtures")]
            super::execution_fixture::at("grant_source", &self.identity.conversation_id, &call_id)?;
            let grants_patch = if self.worker.is_none()
                && let Some(pa) = &mut self.prepared_assistant
            {
                pa.permission_grants.push(grant.facts.clone());
                json!({"permissionGrants": pa.permission_grants})
            } else {
                json!({"permissionGrants":[grant.facts]})
            };
            self.expected = self.commit_tool_patch(
                "grant",
                &call_id,
                &self.expected,
                &message_id,
                &grants_patch,
            )?;
        }
        #[cfg(feature = "test-fixtures")]
        super::fixture_fault(&self.home, "after_grant");
        let browser_cancelled = peer_protocol::browser::BrowserCapability::from_id(&capability)
            .is_some()
            && grant.facts["reason"] == "permission_cancelled";
        let approval_flags = (
            operation.requires_process_approval,
            operation.requires_once_approval,
            operation.requires_scoped_approval,
            operation.destructive_review,
        );
        let (outcome, interrupted, background) = if grant.facts["granted"] == true {
            self.dispatch_tool(effect, &mut grant, &dispatch, &scopes)
                .await?
        } else if let Some(error) = grant.read_path_error {
            (EffectOutcome::not_dispatched(error.0), None, false)
        } else {
            (
                EffectOutcome {
                    status: if browser_cancelled || grant.terminal == Some(HostError("CANCELLED")) {
                        "cancelled"
                    } else {
                        "denied"
                    },
                    output: if grant.facts["reason"] == "read_only_shell_denied" {
                        json!({"code":"read_only_shell_denied","dispatched":false,"stage":diagnostic.as_ref().and_then(|f|f["stage"].as_u64()).unwrap_or(1),"reason":diagnostic.as_ref().and_then(|f|f["reason"].as_str()).unwrap_or("policy_denied")})
                    } else {
                        json!({})
                    },
                    error: Some(if browser_cancelled {
                        "CANCELLED"
                    } else if hook.ended_interruption {
                        hook.error
                            .map(|error| error.0)
                            .unwrap_or("hook_interrupted")
                    } else if grant.facts["reason"] == "read_only_shell_denied" {
                        "read_only_shell_denied"
                    } else if input_unavailable {
                        interaction::UNAVAILABLE
                    } else if let Some(reason) = grant.goal_denial {
                        reason
                    } else if hook.decision == crate::hook_policy::HookDecision::Deny {
                        "hook_denied"
                    } else if hook.decision == crate::hook_policy::HookDecision::Ask
                        && grant.facts["reason"] == "tui_approval_unavailable"
                    {
                        "hook_approval_required"
                    } else if hook.decision == crate::hook_policy::HookDecision::Ask
                        && grant.facts["reason"] == "denied_in_tui"
                    {
                        "hook_approval_denied"
                    } else if self.automation_policy.is_some()
                        && let Some(reason) = match grant.facts["reason"].as_str() {
                            Some("automation_high_risk_blocked") => {
                                Some("automation_high_risk_blocked")
                            }
                            Some("automation_capability_blocked") => {
                                Some("automation_capability_blocked")
                            }
                            Some("automation_observe_read_only") => {
                                Some("automation_observe_read_only")
                            }
                            Some("automation_capability_not_granted") => {
                                Some("automation_capability_not_granted")
                            }
                            _ => None,
                        }
                    {
                        reason
                    } else {
                        "permission_denied"
                    }),
                    artifacts: vec![],
                    ended: true,
                    materialization: None,
                    input_diagnostic: None,
                    not_dispatched: true,
                },
                None,
                false,
            )
        };
        let settlement = ToolSettlement {
            retain_live_output,
            name: call.name,
            capability,
            call_id: call_id.clone(),
            dispatch,
            message_id,
            args,
            write_scope,
            scopes,
            approval_flags,
            grant,
            hook,
            evidence,
            progress,
            kind,
            is_user_input,
            input_unavailable,
        };
        if let Some(pending) = self.browser_dialog.as_mut()
            && pending.write.tool_call_id == call_id
            && pending.original.is_none()
        {
            let interim = json!({"status":"dialog_pending","toolCallId":call_id,"capabilityId":settlement.capability,
                "error":{"code":"browser_dialog_required"},
                "output":{"status":"dialog_pending","settled":false,"nextTool":"browser_dialog",
                    "dialogId":pending.notice.dialog_id,"kind":pending.notice.kind,"profileId":pending.profile,
                    "origin":pending.notice.origin,"untrusted":true}});
            pending.original = Some(settlement);
            self.remember_direct_result(&call_id, &interim, Some(""), true);
            return Ok(ToolStep::Continue(call_id));
        }
        self.complete_tool(settlement, outcome, interrupted, background)
            .await
    }

    pub(super) async fn complete_tool(
        &mut self,
        settlement: ToolSettlement,
        outcome: EffectOutcome,
        interrupted: Option<HostError>,
        background: bool,
    ) -> Result<ToolStep, HostError> {
        let ToolSettlement {
            retain_live_output,
            name,
            capability,
            call_id,
            dispatch,
            message_id,
            args,
            write_scope,
            scopes,
            approval_flags,
            grant,
            mut hook,
            evidence,
            progress,
            kind,
            is_user_input,
            input_unavailable,
        } = settlement;
        let operation = permission::PermissionCall {
            call: &call_id,
            capability: &capability,
            tool: &name,
            args: &args,
            cwd: None,
            write_scope: write_scope.as_ref(),
            resource_scopes: &scopes,
            requires_process_approval: approval_flags.0,
            requires_once_approval: approval_flags.1,
            requires_scoped_approval: approval_flags.2,
            destructive_review: approval_flags.3,
        };
        #[cfg(feature = "test-fixtures")]
        super::fixture_fault(&self.home, "after_effect");
        #[cfg(feature = "test-fixtures")]
        if outcome.ended && !outcome.not_dispatched {
            super::execution_fixture::at(
                "effect_observed",
                &self.identity.conversation_id,
                &call_id,
            )?;
        }
        let observation = if self
            .worker
            .as_ref()
            .is_some_and(|worker| worker.lease.is_verifier())
        {
            verifier_observation(&capability, &args, &outcome)?
        } else {
            None
        };
        let mut result = json!({"toolCallId":call_id,"capabilityId":capability,"status":outcome.status,"output":outcome.output,"outputPreview":{"kind":"json"},"completedAt":now(),"evidence":{"evidenceId":format!("evidence-{}",uuid::Uuid::new_v4()),"toolCallId":call_id,"summary":format!("{}: {}",name,outcome.status),"artifactRefs":outcome.artifacts}});
        if capability == "local.browser.observe" && result["output"]["goalArtifactRef"].is_string()
        {
            result["evidence"]["visualEpoch"] = json!({
                "goalPlanId": result["output"]["goalPlanId"],
                "documentEpoch": result["output"]["documentEpoch"],
                "goalTargetGeneration": result["output"]["goalTargetGeneration"],
                "goalArtifactRef": result["output"]["goalArtifactRef"],
            });
        }
        if capability == peer_protocol::interactive_result::INTERACTIVE_PUBLISH_CAPABILITY
            && let Some(artifacts) = result["output"]
                .as_object_mut()
                .and_then(|output| output.remove("userArtifacts"))
        {
            result["evidence"]["userArtifacts"] = artifacts;
            if let Some(created_at) = result["output"]
                .as_object_mut()
                .and_then(|output| output.remove("publicationCreatedAt"))
            {
                result["evidence"]["publicationCreatedAt"] = created_at;
            }
        }
        if let Some(extra) = evidence.filter(|_| grant.read_path_error.is_none()) {
            result["evidence"]
                .as_object_mut()
                .ok_or(HostError("evidence_invalid"))?
                .extend(
                    extra
                        .as_object()
                        .ok_or(HostError("evidence_invalid"))?
                        .clone(),
                );
            result["evidence"]["status"] = json!(outcome.status);
        }
        result["evidence"]["permissionGrantId"] = grant.facts["grantId"].clone();
        if outcome.not_dispatched {
            result["evidence"]["dispatchOutcome"] = json!("not_dispatched");
        } else if outcome.error == Some("execution_outcome_unknown") {
            result["evidence"]["dispatchOutcome"] = json!("unknown");
        }
        if let Some(error) = grant.read_path_error {
            result["evidence"]["summary"] =
                json!(format!("{}: not dispatched ({})", name, error.0));
        }
        if !grant.additional.is_empty() {
            result["evidence"]["readScopeDecisions"] = json!(grant.additional);
        }
        if let Some(process) = self
            .store
            .read_conversation_execution(&self.identity.conversation_id)?
            .and_then(|r| {
                r.pending_tools
                    .into_iter()
                    .find(|p| p.tool_call_id == call_id)
            })
            .and_then(|p| p.native_process)
        {
            result["evidence"]["nativeProcess"] = json!(process);
        }
        if let Some(binding) = self.foreground_shell_evidence(&call_id, &dispatch)? {
            result["evidence"]["shellSession"] = binding;
        }
        if let Some(error) = outcome.tool_error() {
            result["error"] = error;
        }
        if result["status"] == "denied" {
            super::tool_security::diagnose(&mut result, &name, &args, &self.workspace);
        }
        let mut current_observation =
            (kind == crate::providers::ToolOutputKind::TurnObservation).then(|| {
                let output = std::mem::take(&mut result["output"]);
                let source_version = format!("{:x}", Sha256::digest(output.to_string().as_bytes()));
                result["evidence"]["observation"] = json!({
                    "sourceVersion": source_version,
                    "workspaceId": output["bot"]["workspaceId"],
                    "count": output["items"].as_array().map(Vec::len),
                    "hasNextPage": output["nextCursor"].is_string() || output["hasOlderMessages"] == true,
                    "truncated": output["truncated"],
                });
                result["output"] = json!({
                    "ok": output["ok"],
                    "kind": "cross_project_observation",
                    "count": output["items"].as_array().map(Vec::len),
                    "truncated": output["truncated"],
                    "code": output["code"],
                });
                output
            });
        let run_post = !is_user_input
            && grant.facts["granted"] == true
            && outcome.ended
            && !background
            && !outcome.not_dispatched
            && outcome.error != Some("execution_outcome_unknown");
        let protected = self.protected_hook_surface();
        let mut hook_interrupted = None;
        if protected
            && run_post
            && let Err(error) = RuntimeSandboxFacade::settle_tool_output(
                &self.home,
                self.lifecycle_identity(&dispatch),
                &result,
                current_observation.as_ref().unwrap_or(&result["output"]),
                &self.external,
            )
        {
            result["output"] = json!({"kind":"post_hook_blocked"});
            result["evidence"]["postHook"] = json!({"decision":"deny","code":error});
            hook_interrupted = Some(HostError(error));
        }
        let mut hook_unproven = None;
        if !protected
            && self.worker.is_none()
            && !is_user_input
            && grant.facts["granted"] == true
            && (outcome.ended || background)
            && !outcome.not_dispatched
            && interrupted.is_none()
            && !self.owned.is_cancelled()
            && !self.external.is_cancelled()
        {
            let after = self
                .tool_hooks(
                    peer_store::HookPhase::PostToolUse,
                    operation,
                    &dispatch,
                    Some(&result),
                )
                .await;
            hook.records.extend(after.records);
            if after.ended_interruption {
                hook_interrupted = after.error;
            } else {
                hook_unproven = after.error;
            }
        }
        if !hook.records.is_empty() {
            result["evidence"]["hooks"] = json!(hook.records);
            result["evidence"]["hookFinalDecision"] = json!(hooks::decision_name(hook.decision));
        }
        super::tool_security::redact(&mut result["output"]);
        if let Some(error) = result.get_mut("error") {
            super::tool_security::redact(error);
        }
        if let Some(value) = &mut current_observation {
            super::tool_security::redact(value);
        }
        let home = self.home.clone();
        let conversation = self.identity.conversation_id.clone();
        let tool_name = name.clone();
        let tool_capability = capability.clone();
        let foreground = self.store.foreground().cloned();
        // A scoped control caller has its own response budget and cannot use
        // the native model's archive reader. The journal still receives the
        // same archived result, including its immutable content reference.
        let live_output =
            (retain_live_output && hook_interrupted.is_none()).then(|| result["output"].clone());
        // Effect completion has already been observed. Content publication is a
        // separately owned task; caller cancellation cannot discard its result.
        let task = tokio::task::spawn_blocking(move || {
            let shell_start =
                background.then(|| crate::providers::background_start_fields(&result));
            let mut result = if foreground.is_some()
                && !crate::tool_result_content::skips_archive(&tool_name, &tool_capability)
            {
                crate::tool_result_content::archive_scoped(
                    (&home, foreground.as_ref()),
                    &conversation,
                    result,
                    kind,
                    ArchivePolicy::LargeOnly,
                    &|| false,
                )?
            } else {
                publish_tool_output(
                    (&tool_name, &tool_capability),
                    &home,
                    &conversation,
                    result,
                    kind,
                    ArchivePolicy::LargeOnly,
                    &CancellationToken::new(),
                )?
            };
            crate::providers::restore_background_start_fields(&mut result, shell_start)
                .map_err(|error| error.0)?;
            Ok::<_, &'static str>(result)
        });
        let mut result = task
            .await
            .map_err(|_| HostError("artifact_unavailable"))?
            .map_err(HostError)?;
        let plan_id = self
            .worker
            .as_ref()
            .map(|worker| worker.lease.plan_id())
            .or_else(|| self.delegated_contract.as_ref()?.plan_id.as_deref())
            .map(str::to_owned);
        if let Some(plan_id) = &plan_id {
            result["evidence"]["hostPlanId"] = json!(plan_id);
        }
        let all_grants = std::iter::once(grant.facts.clone())
            .chain(grant.additional.clone())
            .collect::<Vec<_>>();
        self.tool_facts(
            &message_id,
            &call_id,
            &dispatch,
            &name,
            &capability,
            &args,
            &result,
            &all_grants,
        )?;
        #[cfg(feature = "test-fixtures")]
        super::fixture_fault(&self.home, "after_tool_facts");
        // The first entry is the canonical tool-result reference. Keep just
        // that reference when handing off to a potentially slow output port.
        let evidence_ref = (HostToolEvidence {
            conversation_id: &self.identity.conversation_id,
            plan_id: plan_id.as_deref(),
            stream_id: Some(&self.identity.stream_id),
            tool_name: &name,
            capability_id: &capability,
            tool_call_id: &call_id,
            grant: &grant.facts,
            result: &result,
        })
        .project(&self.home, None)?
        .into_iter()
        .next()
        .and_then(|record| record["evidenceRef"].as_str().map(str::to_owned));
        if let Some(f) = self.store.foreground() {
            f.evidence(&call_id, evidence_ref.as_deref())?;
        }
        if let Some(error) = hook_unproven {
            return Err(error);
        }
        let settled = ConversationEvent::ToolSettled {
            call_id: &call_id,
            result: &result,
            evidence_ref: evidence_ref.as_deref(),
        };
        if background {
            self.acknowledge_background_start(&call_id)?;
            self.remember_direct_result(&call_id, &result, evidence_ref.as_deref(), true);
            self.publish(settled).await?;
            if let Some(error) = hook_interrupted.or(grant.terminal) {
                return Err(error);
            }
            return Ok(ToolStep::Continue(call_id));
        }
        if !outcome.ended || outcome.error == Some("execution_outcome_unknown") {
            self.retain_uncontained_claim(&call_id);
            return Err(HostError("execution_outcome_unknown"));
        }
        let receipt =
            self.store
                .settle_conversation_tool(&mut self.run, &call_id, &message_id, &now())?;
        if let Err(error) = self.publication(receipt) {
            self.owned.cancel();
            return Err(error);
        }
        self.settle_tool_claim_after_effect(&call_id)?;
        let live_result = current_observation
            .filter(|_| hook_interrupted.is_none())
            .or(live_output)
            .map(|output| {
                let mut live = result.clone();
                live["output"] = output;
                live
            });
        self.remember_direct_result(
            &call_id,
            live_result.as_ref().unwrap_or(&result),
            evidence_ref.as_deref(),
            false,
        );
        if let (Some(worker), Some(observation)) = (&mut self.worker, observation) {
            worker.observe(observation);
        }
        self.publish(settled).await?;
        if let Some(error) = interrupted.or(hook_interrupted).or(grant.terminal) {
            return Err(error);
        }
        if self.owned.is_cancelled() || self.external.is_cancelled() {
            return Err(HostError("CANCELLED"));
        }
        if input_unavailable {
            return Ok(ToolStep::UserInputUnavailable);
        }
        if is_user_input {
            return Ok(ToolStep::RequestedUserInput);
        }
        if capability == crate::providers::interaction::PARENT_QUESTION_CAPABILITY
            && result["status"] == "success"
        {
            return Ok(ToolStep::RequestedParentInput {
                call_id,
                payload: serde_json::from_value(args)
                    .map_err(|_| HostError("coordination_question_invalid"))?,
            });
        }
        if outcome.status == "denied"
            && (self.surface == ExecutionSurface::DelegatedVerification || self.repairing_goal())
        {
            return Err(HostError("permission_denied"));
        }
        let fact = match progress.as_ref().and_then(|slot| slot.get()) {
            Some(fact) => fact.clone(),
            None => crate::progress::ProgressFact::settled(&name, &args, &result, &call_id),
        };
        Ok(match fact {
            Some(fact) => ToolStep::Settled(call_id, Box::new(fact)),
            None => ToolStep::Continue(call_id),
        })
    }
    fn protected_hook_surface(&self) -> bool {
        self.providers.write_scope().is_some()
    }

    fn lifecycle_identity<'a>(&'a self, dispatch: &'a str) -> LifecycleIdentity<'a> {
        LifecycleIdentity {
            run: &self.identity.conversation_id,
            attempt: &self.identity.stream_id,
            lease: &self.run.owner().host_id,
            effect: dispatch,
        }
    }

    fn deterministic_pre_tool(
        &self,
        dispatch: &str,
        args: &Value,
        permission: ProviderPermission,
        scopes: &[ExecutionResourceScope],
    ) -> hooks::Hooks {
        let result = crate::sandbox_runtime::check_tool_inputs(
            args,
            permission,
            scopes,
            |digest, action| {
                RuntimeSandboxFacade::check_hook(
                    &self.home,
                    self.lifecycle_identity(dispatch),
                    HookPhase::PreToolUse,
                    digest,
                    action,
                    &self.external,
                )
                .map_err(HostError)
            },
        );
        if result.is_ok() {
            hooks::Hooks::default()
        } else {
            hooks::Hooks {
                decision: crate::hook_policy::HookDecision::Deny,
                ..hooks::Hooks::default()
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn tool_facts(
        &mut self,
        message_id: &str,
        call: &str,
        dispatch: &str,
        tool: &str,
        capability: &str,
        args: &Value,
        result: &Value,
        grants: &[Value],
    ) -> Result<(), HostError> {
        let (fresh, siblings) = self
            .store
            .read_tool_intent(&self.identity.conversation_id, message_id)?;
        // Accept only a late factual update to this exact owned intent. This
        // cannot rebase cognition or authorize another effect after foreign input.
        if !fresh.same_execution_source(&self.expected) {
            self.owned.cancel();
            let run = self
                .store
                .read_conversation_execution(&self.identity.conversation_id)?
                .ok_or(HostError("conversation_execution_changed"))?;
            let digest = peer_protocol::approval_args_digest(args)
                .map_err(|_| HostError("permission_arguments_invalid"))?;
            if !fresh.same_authority_after_content_commit(&self.expected)
                || run.identity != self.identity
                || run.owner != *self.run.owner()
                || !run.pending_tools.iter().any(|pending| {
                    pending.tool_call_id == call
                        && pending.dispatch_id == dispatch
                        && pending.args_digest == digest
                        && pending.message_id == message_id
                        && pending.capability_id == capability
                        && pending.phase != peer_protocol::ConversationDispatchPhase::OutcomeUnknown
                })
            {
                return Err(HostError("conversation_execution_changed"));
            }
        }
        #[cfg(feature = "test-fixtures")]
        super::execution_fixture::at("result_source", &self.identity.conversation_id, call)?;
        let row = fresh
            .history
            .messages
            .iter()
            .find(|m| m["id"] == message_id)
            .ok_or(HostError("conversation_tool_intent_changed"))?;
        let original = row["segments"]
            .as_array()
            .and_then(|s| {
                s.iter()
                    .find(|s| s["type"] == "tool-call" && s["toolCallId"] == call)
            })
            .ok_or(HostError("conversation_tool_intent_changed"))?;
        if row["role"] != "assistant"
            || row["streamId"] != self.identity.stream_id
            || if peer_protocol::browser::BrowserCapability::from_id(capability).is_some() {
                let digest = peer_protocol::approval_args_digest(args)
                    .map_err(|_| HostError("permission_arguments_invalid"))?;
                !peer_protocol::browser::matches_recorded_arguments(
                    capability,
                    &original["args"],
                    &digest,
                )
            } else {
                original["args"] != *args
            }
            || original["tool"] != tool
            || original.get("result").is_some_and(|r| r != result)
        {
            return Err(HostError("conversation_tool_intent_changed"));
        }
        let prepared = self
            .prepared_assistant
            .as_ref()
            .filter(|_| self.worker.is_none());
        let expected_grants = match prepared {
            Some(assistant) => assistant.permission_grants.clone(),
            None if grants.first().is_some_and(|grant| grant["granted"] == true) => {
                vec![grants[0].clone()]
            }
            None => Vec::new(),
        };
        let mut merged_grants = expected_grants.clone();
        for grant in grants {
            let stored = grant["grantId"]
                .as_str()
                .and_then(|id| merged_grants.iter().find(|g| g["grantId"] == id));
            match stored {
                Some(existing) if existing != grant => {
                    return Err(HostError("conversation_tool_intent_changed"));
                }
                Some(_) => {}
                None => merged_grants.push(grant.clone()),
            }
        }
        // A previously recorded identical result can already own the final grant list.
        // A late observed result cannot replace a foreign authorization.
        // Prepared assistant rows created by older clients can omit the grant
        // array until the first decision is published.
        let original_grants = match row.get("permissionGrants") {
            None if prepared.is_some() => expected_grants.is_empty(),
            Some(stored) => stored == &json!(expected_grants),
            None => false,
        };
        if !original_grants
            && !(original.get("result") == Some(result)
                && row["permissionGrants"] == json!(merged_grants))
        {
            return Err(HostError("conversation_tool_intent_changed"));
        }
        let prepared_mode = prepared.is_some();
        let mut segments = row["segments"].as_array().unwrap().clone();
        let ended_at_ms = crate::capability::milliseconds(&now()).unwrap_or(0);
        let mut matched = 0;
        for segment in &mut segments {
            if segment["type"] == "tool-call" && segment["toolCallId"] == call {
                matched += 1;
                if prepared_mode && segment.get("result").is_none() {
                    segment["endedAtMs"] = json!(ended_at_ms);
                    if let Some(started) = segment["startedAtMs"].as_i64() {
                        segment["durationMs"] = json!((ended_at_ms - started).max(0));
                    }
                }
                segment["result"] = result.clone();
            }
        }
        if matched != 1 {
            return Err(HostError("conversation_tool_intent_changed"));
        }
        if prepared_mode && let Some(assistant) = &mut self.prepared_assistant {
            assistant.segments = segments.clone();
            assistant.permission_grants = merged_grants.clone();
        }
        let patch = json!({"segments":segments,"permissionGrants":merged_grants});
        #[cfg(feature = "test-fixtures")]
        super::execution_fixture::with_patch(
            "result_patch",
            &self.identity.conversation_id,
            call,
            Some(&patch),
        )?;
        self.expected = match self.commit_tool_patch("result", call, &fresh, message_id, &patch) {
            Ok(committed) => committed,
            Err(error) if error.0 == peer_store::StoreError::VersionChanged.code() => {
                // Another publisher can already have recorded this exact observation.
                // Verify the remaining transcript too before accepting the receipt.
                let (observed, observed_siblings) = self
                    .store
                    .read_tool_intent(&self.identity.conversation_id, message_id)?;
                let mut canonical = row.clone();
                canonical["segments"] = patch["segments"].clone();
                canonical["permissionGrants"] = patch["permissionGrants"].clone();
                if observed_siblings != siblings
                    || !observed.same_result_publication(&fresh)
                    || observed.history.messages.as_slice() != [canonical]
                {
                    return Err(error);
                }
                observed
            }
            Err(error) => return Err(error),
        };
        Ok(())
    }

    async fn prepare_tool_intent(
        &mut self,
        tool_name: &str,
        capability: &str,
        args: &Value,
        declared_scopes: Vec<Value>,
    ) -> Result<(String, String, String), HostError> {
        let args_digest = peer_protocol::approval_args_digest(args)
            .map_err(|_| HostError("permission_arguments_invalid"))?;
        let private_record = crate::providers::browser::argument_record(capability, args);
        let commitment = private_record
            .as_ref()
            .map(|_| peer_protocol::browser::argument_commitment(&args_digest));
        let recorded = commitment.as_ref().unwrap_or(args);
        let call_id = self
            .direct_call_id
            .take()
            .unwrap_or_else(|| format!("call-{}", uuid::Uuid::new_v4()));
        let dispatch = format!("dispatch-{}", uuid::Uuid::new_v4());
        let started_at_ms = crate::capability::milliseconds(&now()).unwrap_or(0);
        let prepared_mode = self.worker.is_none() && self.prepared_assistant.is_some();
        let message_id = if prepared_mode {
            self.prepared_assistant
                .as_ref()
                .expect("checked prepared_assistant")
                .message_id
                .clone()
        } else {
            format!("message-{}", uuid::Uuid::new_v4())
        };
        if prepared_mode {
            let tool_segment = json!({
                "type": "tool-call",
                "tool": tool_name,
                "toolCallId": call_id,
                "args": recorded,
                "startedAtMs": started_at_ms,
            });
            let segments_value = {
                let pa = self
                    .prepared_assistant
                    .as_mut()
                    .ok_or(HostError("prepared_assistant_unavailable"))?;
                pa.segments.push(tool_segment);
                json!(pa.segments)
            };
            self.source_current()?;
            self.expected = self.commit_tool_patch(
                "intent",
                &call_id,
                &self.expected,
                &message_id,
                &json!({"segments": segments_value, "streamId": self.identity.stream_id}),
            )?;
        } else {
            let mut message = json!({
                "id": message_id,
                "role": "assistant",
                "content": "",
                "createdAt": now(),
                "streamId": self.identity.stream_id,
                "segments": [{"type": "tool-call", "tool": tool_name, "toolCallId": call_id, "args": recorded}],
                "permissionGrants": [],
            });
            if self.direct_reissue.is_some() {
                message["directReissued"] = json!(true);
            }
            self.append(&message)?;
        }
        let admission = self.tool_admission()?;
        let intent = ConversationPendingTool {
            tool_call_id: call_id.clone(),
            dispatch_id: dispatch.clone(),
            message_id: message_id.clone(),
            capability_id: capability.to_owned(),
            args_digest,
            phase: ConversationDispatchPhase::Prepared,
            declared_scopes,
            admission,
            native_process: None,
        };
        let receipt = if let Some(p) = &self.browser_dialog {
            self.store.prepare_browser_dialog_decision(
                &mut self.run,
                &intent,
                &p.notice.dialog_id,
                p.grant.facts["grantId"]
                    .as_str()
                    .ok_or(HostError("permission_grant_invalid"))?,
                &serde_json::to_value(&p.write).map_err(|_| HostError("browser_dialog_invalid"))?,
                &now(),
            )?
        } else {
            self.store
                .prepare_conversation_tool(&mut self.run, &intent, &now(), None)?
        };
        self.publication(receipt)?;
        self.publish(ConversationEvent::ToolPrepared {
            call_id: &call_id,
            tool: tool_name,
            arguments: private_record.as_ref().unwrap_or(args),
        })
        .await?;
        Ok((call_id, dispatch, message_id))
    }

    pub(super) async fn reject_direct_tool(
        &mut self,
        tool: &str,
        code: &'static str,
    ) -> Result<ToolStep, HostError> {
        let capability = self
            .projection
            .capability(tool)
            .unwrap_or("local.unprojected")
            .to_owned();
        self.deny_unprepared_tool(tool, &capability, json!({}), UnpreparedRejection::new(code))
            .await
    }

    async fn deny_unprepared_tool(
        &mut self,
        tool_name: &str,
        capability: &str,
        args: Value,
        rejection: UnpreparedRejection<'_>,
    ) -> Result<ToolStep, HostError> {
        let reason = rejection.code;
        let (call_id, dispatch, message_id) = self
            .prepare_tool_intent(tool_name, capability, &args, vec![])
            .await?;
        let revision = self.access.snapshot()?.1;
        let mut grant_facts = json!({
            "grantId": format!("grant-{}", uuid::Uuid::new_v4()),
            "toolCallId": call_id,
            "granted": false,
            "scope": capability,
            "duration": "denied",
            "decidedAt": now(),
            "reason": reason,
            "metadata": {
                "policyRevision": self.access.policy_revision(&self.identity.stream_id, revision)?,
            },
        });
        if let Some(risk_error) = rejection.risk_error {
            grant_facts["metadata"]["shellRiskError"] = json!(risk_error);
        }
        let mut result = json!({
            "toolCallId": call_id,
            "capabilityId": capability,
            "status": "denied",
            "output": if interaction::is_parent_coordination(capability) {
                json!({"ok":false,"code":reason,"ended":false})
            } else { json!({}) },
            "outputPreview": { "kind": "json" },
            "completedAt": now(),
            "error": rejection.tool_error(),
            "evidence": {
                "evidenceId": format!("evidence-{}", uuid::Uuid::new_v4()),
                "toolCallId": call_id,
                "permissionGrantId": grant_facts["grantId"],
                "summary": format!("{tool_name}: denied"),
                "artifactRefs": [],
                "dispatchOutcome": "not_dispatched",
            },
        });
        super::tool_security::diagnose(&mut result, tool_name, &args, &self.workspace);
        if capability == "local.shell.exec"
            && self
                .delegated_contract
                .as_ref()
                .is_some_and(|c| c.read_only)
        {
            result["output"]["dispatched"] = json!(false);
            result["output"]["reason"] = json!(reason);
            result["output"]["code"] = json!("read_only_shell_denied");
        }
        self.tool_facts(
            &message_id,
            &call_id,
            &dispatch,
            tool_name,
            capability,
            &args,
            &result,
            std::slice::from_ref(&grant_facts),
        )?;
        let evidence_ref = (HostToolEvidence {
            conversation_id: &self.identity.conversation_id,
            plan_id: None,
            stream_id: Some(&self.identity.stream_id),
            tool_name,
            capability_id: capability,
            tool_call_id: &call_id,
            grant: &grant_facts,
            result: &result,
        })
        .project(&self.home, None)?
        .into_iter()
        .next()
        .and_then(|record| record["evidenceRef"].as_str().map(str::to_owned));
        let receipt =
            self.store
                .settle_conversation_tool(&mut self.run, &call_id, &message_id, &now())?;
        if let Err(error) = self.publication(receipt) {
            self.owned.cancel();
            return Err(error);
        }
        self.remember_direct_result(&call_id, &result, evidence_ref.as_deref(), false);
        self.publish(ConversationEvent::ToolSettled {
            call_id: &call_id,
            result: &result,
            evidence_ref: evidence_ref.as_deref(),
        })
        .await?;
        if self.owned.is_cancelled() || self.external.is_cancelled() {
            return Err(HostError("CANCELLED"));
        }
        Ok(match rejection.input {
            Some(input) => ToolStep::RejectedInput(call_id, input),
            None => match crate::progress::ProgressFact::settled(
                tool_name,
                &json!({}),
                &result,
                &call_id,
            ) {
                Some(fact) => ToolStep::Settled(call_id, Box::new(fact)),
                None => ToolStep::Continue(call_id),
            },
        })
    }
}

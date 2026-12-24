use super::*;

impl SessionSupervisor {
    pub fn resume_session(
        &self,
        workspace_id: &str,
        session_id: &str,
        holds_lease: bool,
    ) -> Result<WorkSessionSummary, ProjectError> {
        self.control_session(
            workspace_id,
            session_id,
            "resume",
            "user_resume",
            holds_lease,
        )
    }

    pub fn decide_plan_approval(
        &self,
        workspace_id: &str,
        approval_id: &str,
        approve: bool,
        holds_lease: bool,
    ) -> Result<WorkSessionSummary, ProjectError> {
        if !holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let _transition = self.transition_lock()?;
        let rows = self.approvals.list(Some(workspace_id), None)?;
        let expected = rows
            .iter()
            .find(|r| r["approvalId"].as_str() == Some(approval_id))
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let plan_id = expected["planId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let mut plan = self.read_plan(plan_id)?;
        let origin = &plan["delegationOrigin"];
        if origin["workspaceId"] != workspace_id
            || origin["phase"] != "awaiting_approval"
            || origin["planApprovalId"]
                .as_str()
                .is_some_and(|id| id != approval_id)
        {
            return Err(ProjectError::code("approval_scope_changed"));
        }
        let at = now_iso();
        let state = if approve {
            ApprovalState::Approved
        } else {
            ApprovalState::Denied
        };
        self.approvals.decide(
            expected,
            state,
            ApprovalDecision::LocalUser,
            &at,
            (!approve).then_some("local_user_denied"),
            None,
        )?;
        plan["approval"] = json!({
            "decision": state.as_str(),
            "approvalId": approval_id,
            "decidedAt": at,
            "decidedBy": "local_ui",
        });
        if approve {
            plan["status"] = json!("accepted");
            plan["delegationOrigin"]["phase"] = json!("queued");
        } else {
            plan["status"] = json!("cancelled");
            plan["delegationOrigin"]["phase"] = json!("cancelled");
            // A denied plan never started a worker and has no pending stop.
            plan["delegationOrigin"]["cancellation"] = json!({
                "operationId": uuid::Uuid::new_v4().to_string(),
                "phase": "completed",
                "reason": "plan_approval_denied",
                "requestedAt": at,
                "completedAt": at,
            });
        }
        plan["updatedAt"] = json!(at);
        if approve {
            self.write_plan(&plan)?;
        } else {
            self.persist_terminal_transition(&mut plan, "user")?;
        }
        Ok(self.summarize(&plan))
    }

    pub fn cancel_workspace_sessions(
        &self,
        workspace_id: &str,
        reason: &str,
        holds_lease: bool,
    ) -> Result<Vec<String>, ProjectError> {
        if !holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let mut cancelled = Vec::new();
        for plan in self.list_workspace_plans(workspace_id) {
            let status = plan["status"].as_str().unwrap_or("");
            if matches!(status, "completed" | "failed" | "cancelled")
                || !plan["resultAcceptance"]["acceptedAt"].is_null()
            {
                continue;
            }
            let Some(sid) = plan["delegationOrigin"]["sessionId"].as_str() else {
                continue;
            };
            self.control_session(workspace_id, sid, "cancel", reason, holds_lease)?;
            cancelled.push(sid.to_owned());
        }
        Ok(cancelled)
    }

    /// Returns `true` when the session is already dead or failed verification (never active
    /// or passing work), so the project agent can autonomously retire/cancel it on wake turns
    /// without waiting for an explicit user cancel prompt.
    pub fn is_dead_or_invalid_session(&self, workspace_id: &str, session_id: &str) -> bool {
        let Some(plan) = self.find_plan_by_session(workspace_id, session_id) else {
            return false;
        };
        Self::is_dead_or_invalid_plan(&plan)
    }

    fn is_dead_or_invalid_plan(plan: &Value) -> bool {
        let origin = &plan["delegationOrigin"];
        if matches!(
            origin["cancellation"]["phase"].as_str(),
            Some("stopping" | "awaiting_outcome")
        ) || matches!(
            plan["runner"]["blockedReason"].as_str(),
            Some(
                "execution_outcome_unknown"
                    | "cancelled_outcome_unknown"
                    | "coordination_reconciliation_required"
            )
        ) {
            return false;
        }
        let status = derive_session_status(plan);
        if status == "failed" {
            return true;
        }
        if status == "result_ready"
            && (origin["independentVerifier"].as_str() == Some("failed")
                || plan["verificationReport"]["passed"].as_bool() == Some(false))
        {
            return true;
        }
        status == "cancelled" && origin["cancellation"]["phase"].as_str() != Some("completed")
    }

    pub(crate) fn resume_session_anchored(
        &self,
        workspace_id: &str,
        session_id: &str,
        anchor_id: &str,
    ) -> Result<WorkSessionSummary, ProjectError> {
        let _transition = self.transition_lock()?;
        let mut plan = self
            .find_plan_by_session(workspace_id, session_id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        if plan["delegationOrigin"]["lastResumeAnchorMessageId"] == anchor_id {
            return Ok(self.summarize(&plan));
        }
        plan["delegationOrigin"]["lastResumeAnchorMessageId"] = json!(anchor_id);
        self.apply_session_control(
            plan,
            session_id,
            "resume",
            "user_resume",
            SessionControlOrigin::User,
        )
    }

    pub fn control_session(
        &self,
        workspace_id: &str,
        session_id: &str,
        action: &str,
        reason: &str,
        holds_lease: bool,
    ) -> Result<WorkSessionSummary, ProjectError> {
        self.control_session_with_origin(
            workspace_id,
            session_id,
            action,
            reason,
            holds_lease,
            SessionControlOrigin::User,
        )
    }

    pub(crate) fn cancel_session_by_agent(
        &self,
        workspace_id: &str,
        session_id: &str,
        reason: &str,
        holds_lease: bool,
    ) -> Result<WorkSessionSummary, ProjectError> {
        self.control_session_with_origin(
            workspace_id,
            session_id,
            "cancel",
            reason,
            holds_lease,
            SessionControlOrigin::ProjectAgent,
        )
    }

    pub(crate) fn cleanup_session(
        &self,
        workspace_id: &str,
        session_id: &str,
        reason: &str,
        holds_lease: bool,
    ) -> Result<WorkSessionSummary, ProjectError> {
        self.control_session_with_origin(
            workspace_id,
            session_id,
            "cancel",
            reason,
            holds_lease,
            SessionControlOrigin::ProjectAgentCleanup,
        )
    }

    pub(crate) fn retain_session_for_recovery(
        &self,
        workspace_id: &str,
        session_id: &str,
        holds_lease: bool,
    ) -> Result<(), ProjectError> {
        if !holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let _transition = self.transition_lock()?;
        let Some(plan) = self.find_plan_for_recovery(workspace_id, session_id)? else {
            return Ok(());
        };
        self.apply_session_control(
            plan,
            session_id,
            "cancel",
            "recovery_retain",
            SessionControlOrigin::HistoryRecovery,
        )?;
        Ok(())
    }

    fn control_session_with_origin(
        &self,
        workspace_id: &str,
        session_id: &str,
        action: &str,
        reason: &str,
        holds_lease: bool,
        origin: SessionControlOrigin,
    ) -> Result<WorkSessionSummary, ProjectError> {
        if !holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let _transition = self.transition_lock()?;
        crate::orchestration::admit_execution(self, workspace_id, session_id)?;
        let plan = self
            .find_plan_by_session(workspace_id, session_id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        self.apply_session_control(plan, session_id, action, reason, origin)
    }

    /// Callers hold the transition lock through the plan write.
    pub(super) fn apply_session_control(
        &self,
        mut plan: Value,
        session_id: &str,
        action: &str,
        reason: &str,
        origin: SessionControlOrigin,
    ) -> Result<WorkSessionSummary, ProjectError> {
        if origin == SessionControlOrigin::ProjectAgentCleanup {
            if plan["delegationOrigin"]["supersededBy"].is_string() {
                return Ok(self.summarize(&plan));
            }
            if !Self::is_dead_or_invalid_plan(&plan) {
                return Err(ProjectError::code("current_user_required"));
            }
        }
        self.authorize_plan(&plan)?;
        let current = derive_session_status(&plan);
        let recovery_retain = origin == SessionControlOrigin::HistoryRecovery;
        let cancellation_completed = current == "cancelled"
            && plan["delegationOrigin"]["cancellation"]["phase"] == "completed";
        if recovery_retain {
            plan["delegationOrigin"]["retainedForRecovery"] = json!(true);
            if current == "accepted" || cancellation_completed {
                // Preserve the original acceptance or cancellation receipt on a repeated retain.
                if cancellation_completed {
                    plan["delegationOrigin"]["cancellation"]["preserveArtifacts"] = json!(true);
                }
                self.write_plan(&plan)?;
                return Ok(self.summarize(&plan));
            }
        }
        if current == "blocked" && action != "cancel" {
            return Err(ProjectError::code("ISOLATION_BLOCKED"));
        }
        if current == "verifying" && action != "cancel" {
            return Err(ProjectError::code("verifier_in_progress"));
        }
        if current == "accepted" || (action != "cancel" && current == "result_ready") {
            return Err(ProjectError::code("session_already_completed"));
        }
        if cancellation_completed {
            return Ok(self.summarize(&plan));
        }
        let at = now_iso();
        match action {
            "pause" => {
                plan["delegationOrigin"]["phase"] = json!("paused");
                plan["updatedAt"] = json!(at);
            }
            "resume" => {
                if worktree_write_reconciliation_pending(&plan) {
                    if origin != SessionControlOrigin::User || current != "paused" {
                        return Err(ProjectError::code("current_user_required"));
                    }
                    self.reconcile_interrupted_write(&mut plan, false)?;
                }
                if matches!(
                    plan["runner"]["blockedReason"].as_str(),
                    Some(
                        "waiting_parent_agent"
                            | "parent_escalated_decision"
                            | "parent_decision_pending_delivery"
                    )
                ) && plan["delegationOrigin"]["coordinationRequestId"].is_string()
                {
                    return Err(ProjectError::code("current_user_required"));
                }

                plan["delegationOrigin"]["phase"] = json!("queued");
                if plan["status"] == "paused" {
                    plan["status"] = json!("accepted");
                }
                if matches!(
                    plan["runner"]["status"].as_str(),
                    Some("waiting_user" | "paused")
                ) {
                    plan["runner"]["status"] = json!("running");
                }
                plan["updatedAt"] = json!(at);
            }
            "cancel" => {
                if current == "verifying" {
                    Self::finish_verifier_run(&mut plan, "interrupted", Some("CANCELLED"));
                }
                plan["status"] = json!("cancelled");
                plan["delegationOrigin"]["phase"] = json!("cancelled");
                plan["delegationOrigin"]["cancellation"] = json!({
                    "operationId": uuid::Uuid::new_v4().to_string(),
                    "reason": reason,
                    "phase": "completed",
                    "requestedAt": at,
                    "completedAt": at,
                });
                if recovery_retain {
                    plan["delegationOrigin"]["cancellation"]["preserveArtifacts"] = json!(true);
                }
                if origin == SessionControlOrigin::ProjectAgentCleanup {
                    plan["delegationOrigin"]["cancellation"]["initiator"] = json!("project_agent");
                } else if origin == SessionControlOrigin::User {
                    plan["delegationOrigin"]["cancellation"]["disposition"] =
                        json!("user_withdrawn");
                } else {
                    plan["delegationOrigin"]["cancellation"]["initiator"] = json!("project_agent");
                    plan["delegationOrigin"]["cancellation"]["disposition"] =
                        json!("host_handoff_replaced");
                }
                if plan["runner"].is_object() {
                    plan["runner"]["status"] = json!("cancelled");
                }
                plan["updatedAt"] = json!(at);
            }
            _ => return Err(ProjectError::code("invalid_action")),
        }
        if action == "cancel" {
            if !recovery_retain {
                self.close_coordination_for_plan_locked(&plan, "session_cancelled")?;
            }

            let canonical_session_id = plan["delegationOrigin"]["sessionId"]
                .as_str()
                .unwrap_or(session_id);
            self.release_path_lease(canonical_session_id);
            self.cancel_live_verification(canonical_session_id);
            if recovery_retain {
                // Historical maintenance settles locally and creates no new Bot wake obligation.
                self.write_plan(&plan)?;
            } else {
                self.persist_terminal_transition(
                    &mut plan,
                    if origin == SessionControlOrigin::User {
                        "user"
                    } else {
                        "project_agent"
                    },
                )?;
            }
        } else {
            self.write_plan(&plan)?;
        }
        Ok(self.summarize(&plan))
    }

    pub fn reprioritize_session(
        &self,
        workspace_id: &str,
        session_id: &str,
        priority: &str,
        holds_lease: bool,
    ) -> Result<WorkSessionSummary, ProjectError> {
        if !holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        if !matches!(priority, "high" | "normal" | "low") {
            return Err(ProjectError::code("invalid_priority"));
        }
        let _transition = self.transition_lock()?;
        let mut plan = self
            .find_plan_by_session(workspace_id, session_id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        plan["delegationOrigin"]["priority"] = json!(priority);
        plan["updatedAt"] = json!(now_iso());
        self.write_plan(&plan)?;
        Ok(self.summarize(&plan))
    }

    /// Startup recovery for an owned workspace: marks orphaned `open` approvals as `stale`/`expired`,
    /// reconciles scheduler queue, and runs native plan recovery on interrupted delegated plans.
    pub async fn recover_workspace(
        &self,
        workspace_id: &str,
        cancel: &CancellationToken,
        holds_lease: bool,
    ) -> Result<usize, ProjectError> {
        if !holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let at = now_iso();
        let summaries = self.list_sessions(workspace_id);
        let mut plans = Vec::new();
        let mut settled = HashSet::new();
        for summary in summaries {
            if let Some(plan) = self.read_settled_plan_projection(&summary)
                && plan["status"] == "completed"
                && plan["delegationOrigin"]["phase"] == "completed"
                && plan["delegationOrigin"]["terminalEvent"].is_null()
                && plan["worktreeOperation"].is_null()
                && plan["deliveryBinding"]["isolationDiagnostic"]["reasonCode"]
                    != "preparation_pending"
            {
                settled.insert(summary.plan_id);
                plans.push((*plan).clone());
            } else if let Ok(plan) = self.read_plan(&summary.plan_id) {
                plans.push(plan);
            }
        }
        self.recover_workspace_approvals(workspace_id, &mut plans, &at)?;
        let mut recovered = 0usize;
        let successors: HashMap<String, Value> = plans
            .iter()
            .filter_map(|plan| {
                let origin = &plan["delegationOrigin"];
                (origin["autonomousRetry"] == true || origin["startedFreshFollowUp"] == true)
                    .then_some(())?;
                Some((
                    origin["supersedes"].as_str()?.to_owned(),
                    origin["sessionId"].clone(),
                ))
            })
            .collect();
        for plan in &mut plans {
            {
                let _transition = self.transition_lock()?;
                if let Some(plan_id) = plan["planId"].as_str() {
                    // A completed accepted plan only needs its body if recovery
                    // will retire it in favor of a previously recorded successor.
                    if settled.contains(plan_id)
                        && (plan["delegationOrigin"]["supersededBy"].is_string()
                            || plan["delegationOrigin"]["sessionId"]
                                .as_str()
                                .is_none_or(|id| !successors.contains_key(id)))
                    {
                        continue;
                    }
                    *plan = self.read_plan(plan_id)?;
                }
                let event = &plan["delegationOrigin"]["terminalEvent"];
                if event["kind"] == "session_ended" && event["workspaceId"] == workspace_id {
                    self.inbox
                        .append(workspace_id, std::slice::from_ref(event))?;
                }
                if external_worker::external(plan)
                    && plan["delegationOrigin"]["phase"] == "running"
                    && crate::session_projection::frozen_runtime_identity(plan).is_some()
                {
                    external_worker::mark_unknown(plan);
                    self.write_plan(plan)?;
                    recovered += 1;
                    continue;
                }
                if self.recover_worktree_lifecycle(workspace_id, plan)? {
                    recovered += 1;
                    continue;
                }
                if self.recover_verification(plan)? {
                    recovered += 1;
                    continue;
                }
            }
            if let Some(successor) = plan["delegationOrigin"]["sessionId"]
                .as_str()
                .and_then(|sid| successors.get(sid))
                && plan["delegationOrigin"]["supersededBy"].is_null()
                && matches!(
                    derive_session_status(plan).as_str(),
                    "result_ready" | "failed" | "accepted" | "interrupted"
                )
            {
                self.retire_replaced_session(plan, successor)?;
                recovered += 1;
            }
            let phase = plan["delegationOrigin"]["phase"].as_str().unwrap_or("");
            let pid = plan["planId"].as_str().unwrap_or("").to_owned();
            if phase == "running" && !pid.is_empty() {
                if plan["delegationOrigin"]["coordinationBinding"].is_object() {
                    if recover_plan(&self.data_home, &pid, cancel).await.is_ok() {
                        recovered += 1;
                    }
                } else if plan["status"] == "executing"
                    && plan["delegationOrigin"]["agentWaitMessageId"].is_null()
                    && plan["runner"]["blockedReason"] != "waiting_parent_agent"
                {
                    plan["status"] = json!("accepted");
                    plan["delegationOrigin"]["phase"] = json!("queued");
                    plan["updatedAt"] = json!(&at);
                    if self.write_plan(plan).is_ok() {
                        recovered += 1;
                    }
                }
            }
        }
        let _ = self.scheduler.reconcile(workspace_id, &plans)?;
        Ok(recovered)
    }
}

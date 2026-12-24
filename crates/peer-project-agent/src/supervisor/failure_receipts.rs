use super::*;

impl SessionSupervisor {
    /// Fail a delegated work session durably and emit `session_ended` (`status: "failed"`),
    /// ensuring runtime/worker errors never leave the session permanently stuck in `executing`/`running`.
    pub fn fail_session(
        &self,
        workspace_id: &str,
        session_id: &str,
        code: &str,
        detail: &str,
        holds_lease: bool,
    ) -> Result<bool, ProjectError> {
        self.fail_session_with_receipt(
            workspace_id,
            session_id,
            WorkerFailure {
                preparation: None,
                code,
                detail,
                diagnostic: None,
            },
            holds_lease,
            None,
        )
    }

    pub fn fail_worker_preparation(
        &self,
        workspace_id: &str,
        session_id: &str,
        facts: peer_protocol::projection::FailureFacts,
        holds_lease: bool,
    ) -> Result<bool, ProjectError> {
        self.fail_session_with_receipt(
            workspace_id,
            session_id,
            WorkerFailure {
                preparation: Some(facts),
                code: "WORKER_MODEL_UNAVAILABLE",
                detail: "Worker model unavailable",
                diagnostic: None,
            },
            holds_lease,
            None,
        )
    }

    pub fn fail_runtime_admission(
        &self,
        workspace_id: &str,
        session_id: &str,
        denied: &peer_runtime::harness::RuntimeDenied,
        holds_lease: bool,
    ) -> Result<bool, ProjectError> {
        let message = denied
            .blockers
            .iter()
            .map(|b| b.reason.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        self.fail_session_with_receipt(
            workspace_id,
            session_id,
            WorkerFailure {
                preparation: None,
                code: denied.code,
                detail: if message.is_empty() {
                    denied.code
                } else {
                    &message
                },
                diagnostic: None,
            },
            holds_lease,
            Some(denied),
        )
    }

    pub fn fail_worker_session(
        &self,
        workspace_id: &str,
        session_id: &str,
        failure: &ProjectError,
        holds_lease: bool,
    ) -> Result<bool, ProjectError> {
        self.fail_session_with_receipt(
            workspace_id,
            session_id,
            WorkerFailure {
                preparation: None,
                code: failure.code,
                detail: &failure.detail,
                diagnostic: failure.matter_failure.as_deref(),
            },
            holds_lease,
            None,
        )
    }

    pub fn fail_worker_episode(
        &self,
        expected: &Value,
        failure: &ProjectError,
        holds_lease: bool,
    ) -> Result<bool, ProjectError> {
        if !holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let _transition = self.transition_lock()?;
        let plan_id = expected["planId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?;
        let mut plan = self.read_plan(plan_id)?;
        Self::check_episode_generation(expected, &plan)?;
        if plan["delegationOrigin"]["phase"] != "running" {
            return Ok(false);
        }
        self.fail_plan(
            &mut plan,
            WorkerFailure {
                preparation: None,
                code: failure.code,
                detail: &failure.detail,
                diagnostic: failure.matter_failure.as_deref(),
            },
            None,
        )
    }

    fn fail_session_with_receipt(
        &self,
        workspace_id: &str,
        session_id: &str,
        failure: WorkerFailure<'_>,
        holds_lease: bool,
        denied: Option<&peer_runtime::harness::RuntimeDenied>,
    ) -> Result<bool, ProjectError> {
        if !holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let _transition = self.transition_lock()?;
        let Some(mut plan) = self.find_plan_by_session(workspace_id, session_id) else {
            return Ok(false);
        };
        self.fail_plan(&mut plan, failure, denied)
    }

    fn fail_plan(
        &self,
        plan: &mut Value,
        failure: WorkerFailure<'_>,
        denied: Option<&peer_runtime::harness::RuntimeDenied>,
    ) -> Result<bool, ProjectError> {
        if matches!(
            plan["status"].as_str(),
            Some("completed" | "failed" | "cancelled")
        ) || matches!(
            plan["delegationOrigin"]["phase"].as_str(),
            Some("blocked" | "awaiting_outcome")
        ) || plan["delegationOrigin"]["runtimeOutcome"] == "unknown"
        {
            return Ok(false);
        }
        let before_launch = plan["delegationOrigin"]["phase"] == "queued"
            && plan["delegationOrigin"]["runtimeAdmission"].is_null()
            && !self.has_live_episode(plan);
        let at = now_iso();
        plan["status"] = json!("failed");
        plan["updatedAt"] = json!(at);
        plan["delegationOrigin"]["phase"] = json!("failed");
        if failure.code == "worker_runtime_aborted" {
            plan["delegationOrigin"]["runtimeOutcome"] = json!("unknown");
        }
        plan["delegationOrigin"]["error"] = json!(failure.code);
        plan["delegationOrigin"]["errorDetail"] = json!(failure.detail);
        plan["failure"] = json!({
            "code": failure.code,
            "message": failure.detail,
            "at": at,
        });
        if before_launch && plan["delegationOrigin"]["matterId"].is_string() {
            plan["failure"]["launchRejected"] = json!(true);
        }
        use peer_protocol::projection::{CauseCode, FailureFacts, FailureStage};
        let preparation = failure.preparation.or_else(|| {
            denied.map(|_| FailureFacts::new(FailureStage::Admission, CauseCode::AdmissionDenied))
        });
        if let Some(facts) = preparation
            && let Some(diagnostic) = verification::attempt_failure(plan, facts)
        {
            plan["failure"]["failureV1"] = json!(diagnostic);
        }
        if let Some(diagnostic) = failure.diagnostic {
            plan["failure"]["diagnostic"] = json!(diagnostic);
        } else if denied.is_some()
            || external_worker::external(plan)
                && crate::session_projection::frozen_runtime_identity(plan).is_none()
        {
            plan["failure"]["diagnostic"] = json!({
                "failureStage": "preflight",
            });
        }
        if let Some(receipt) = denied {
            plan["failure"]["runtimeAdmission"] = json!(receipt);
        }
        let mut failed_tasks = 0usize;
        if let Some(tasks) = plan["tasks"].as_array_mut() {
            for t in tasks {
                if !matches!(t["status"].as_str(), Some("completed" | "cancelled")) {
                    t["status"] = json!("failed");
                    failed_tasks += 1;
                }
            }
        }
        if let Some(progress) = plan.get_mut("progress").and_then(Value::as_object_mut) {
            progress.insert("failed".to_owned(), json!(failed_tasks));
        }
        plan["runner"]["status"] = json!("failed");
        if let Some(session_id) = plan["delegationOrigin"]["sessionId"].as_str() {
            self.release_path_lease(session_id);
        }
        self.persist_terminal_transition(plan, "worker")?;
        Ok(true)
    }

    pub(super) fn check_episode_generation(
        expected: &Value,
        current: &Value,
    ) -> Result<(), ProjectError> {
        let expected = &expected["delegationOrigin"];
        let current = &current["delegationOrigin"];
        if current["workerAdmissionClosed"].is_string()
            && current["workerAdmissionClosed"] == expected["executionGeneration"]
        {
            return Err(ProjectError::code("WORKTREE_FENCED"));
        }
        if current["sessionId"] != expected["sessionId"]
            || current["followUpEpoch"] != expected["followUpEpoch"]
            || current["executionGeneration"] != expected["executionGeneration"]
        {
            return Err(ProjectError::code("session_state_changed"));
        }
        Ok(())
    }

    pub(super) fn record_episode_error(
        &self,
        plan_id: &str,
        expected: &Value,
        owns_lease: &impl Fn() -> bool,
        cancelled: bool,
        error: peer_runtime::capability::CapabilityError,
    ) -> Result<(), ProjectError> {
        let _transition = self.transition_lock()?;
        if !owns_lease() {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let mut plan = self.read_plan(plan_id)?;
        Self::check_episode_generation(expected, &plan)?;
        if !cancelled && error.0 != "CANCELLED" {
            self.fail_plan(
                &mut plan,
                WorkerFailure {
                    preparation: None,
                    code: error.0,
                    detail: error
                        .failure_message()
                        .unwrap_or("The host could not run the delegated task."),
                    diagnostic: None,
                },
                None,
            )?;
            return Ok(());
        }
        if matches!(
            plan["status"].as_str(),
            Some("completed" | "failed" | "cancelled")
        ) || plan["delegationOrigin"]["runtimeOutcome"] == "unknown"
        {
            return Ok(());
        }
        let at = now_iso();
        let latest_reason = plan["delegationOrigin"]["cancellation"]["reason"]
            .as_str()
            .map(str::to_owned);
        let cause = external_worker::resolve_worker_cancel_cause(false, latest_reason.as_deref());
        let terminal = if cause == "user_cancelled" {
            "cancelled"
        } else {
            "interrupted"
        };
        plan["status"] = json!(terminal);
        plan["updatedAt"] = json!(at);
        plan["delegationOrigin"]["phase"] = json!(terminal);
        plan["delegationOrigin"]["cancellation"] = json!({
            "operationId": uuid::Uuid::new_v4().to_string(),
            "reason": cause,
            "phase": "completed",
            "requestedAt": at,
            "completedAt": at,
        });
        if terminal == "interrupted" {
            plan["failure"] = json!({
                "code": cause,
                "at": at,
                "diagnostic": {
                    "failureStage": "execution",
                    "failureReasonCode": cause,
                    "deliveryReasonCode": cause,
                },
            });
        }
        if plan["runner"].is_object() {
            plan["runner"]["status"] = json!(terminal);
        }
        if let Some(tasks) = plan["tasks"].as_array_mut() {
            for t in tasks {
                if !matches!(t["status"].as_str(), Some("completed" | "failed")) {
                    t["status"] = json!(terminal);
                }
            }
        }
        self.persist_terminal_transition(&mut plan, "worker")?;
        Ok(())
    }

    /// When spawn could not resolve a catalog, record the model object that
    /// actually started the Worker. A family-only mock is left untouched.
    pub(super) fn record_launched_worker_model(
        &self,
        plan: &mut Value,
        model: &NativeModel,
    ) -> Result<(), ProjectError> {
        if !worker_slot_is_unspecified(&plan["delegationOrigin"]["modelSelection"]["worker"]) {
            return Ok(());
        }
        let provider_id = model.provider_id();
        let model_id = model.model_id();
        if provider_id.is_empty()
            || provider_id == model.provider()
            || placeholder_model_name(model_id)
        {
            return Ok(());
        }
        let mut raw = json!({
            "providerId": provider_id,
            "modelProviderId": provider_id,
            "modelId": model_id,
            "family": model.provider(),
        });
        if let Some(effort) = model
            .reasoning_effort()
            .filter(|effort| !placeholder_model_name(effort))
        {
            raw["reasoningEffort"] = json!(effort);
        }
        let slot = normalize_model_selection_slot(&raw);
        let plan_id = plan["planId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?
            .to_owned();
        let _guard = self.transition_lock()?;
        let mut latest = self.read_plan(&plan_id)?;
        let current = &latest["delegationOrigin"]["modelSelection"]["worker"];
        if !worker_slot_is_unspecified(current) {
            plan["delegationOrigin"]["modelSelection"]["worker"] = current.clone();
            return Ok(());
        }
        latest["delegationOrigin"]["modelSelection"]["worker"] = slot.clone();
        latest["updatedAt"] = json!(now_iso());
        self.write_plan(&latest)?;
        plan["delegationOrigin"]["modelSelection"]["worker"] = slot;
        Ok(())
    }
}

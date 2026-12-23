//! Durable preparation, activation and recovery of delegated Git bindings.

use super::*;

impl SessionSupervisor {
    pub(crate) fn admit_matter_dispatch(
        &self,
        (workspace_id, workspace): (&str, &Path),
        isolation: &str,
        read_only: bool,
        (target_repo, base_ref): (Option<&str>, Option<&str>),
        runtime_spec: Option<&peer_protocol::runtime_harness::WorkerRuntimeSpec>,
    ) -> Result<Option<String>, ProjectError> {
        if !self.workspace_binding_current(workspace_id, workspace) {
            return Err(ProjectError::code("target_not_authorized"));
        }
        let _selection = self.resolve_worker_selection_for_isolation(
            workspace_id,
            runtime_spec,
            read_only,
            isolation != "none",
        )?;
        let effective = if isolation == "worktree" {
            "worktree"
        } else if read_only || isolation == "none" {
            "none"
        } else {
            isolation
        };
        let lease_mode = if read_only {
            crate::matter::path_lease::PathLeaseMode::ReadOnly
        } else {
            crate::matter::path_lease::PathLeaseMode::Write
        };
        if effective == "none" && target_repo.is_none() && base_ref.is_none() {
            worktree::workbench::guard_path(&self.data_home, workspace, Path::new(""), "")?;
            self.path_leases
                .check_conflict(workspace, Some(workspace), lease_mode, None)?;
            return Ok(None);
        }
        let target = worktree::admit_matter_dispatch(
            &self.data_home,
            (workspace_id, workspace),
            effective,
            target_repo,
            base_ref,
        )?;
        if target.is_none() {
            self.path_leases
                .check_conflict(workspace, Some(workspace), lease_mode, None)?;
        }
        Ok(target)
    }

    pub(super) fn workspace_binding_current(&self, workspace_id: &str, workspace: &Path) -> bool {
        // Native ports normally carry the registration's path. A lower-level
        // caller may run without a registry, but a known scope cannot change roots.
        crate::ProjectRegistry::new(&self.data_home)
            .diagnostic_snapshot()
            .is_ok_and(|entries| {
                entries
                    .iter()
                    .find(|entry| entry.workspace_id == workspace_id)
                    .is_none_or(|entry| {
                        workspace.canonicalize().as_deref().ok()
                            == Some(Path::new(&entry.real_path))
                    })
            })
    }

    pub(super) fn check_execution_isolation(&self, plan: &mut Value) -> Result<(), ProjectError> {
        self.authorize_plan(plan)?;
        if !plan["worktreeOperation"].is_null()
            || plan["worktreeCleanup"]["status"] == "cleaned"
            || worktree_write_reconciliation_pending(plan)
        {
            return Err(ProjectError::code("worktree_reconciliation_required"));
        }
        let binding = &plan["deliveryBinding"];
        if binding["isolationDiagnostic"].is_object() {
            return Err(ProjectError::code("ISOLATION_BLOCKED"));
        }
        if matches!(
            plan["status"].as_str(),
            Some("cancelled" | "awaiting_approval" | "failed")
        ) {
            return Err(ProjectError::code("session_state_changed"));
        }
        if let Some(reason) = self.execution_isolation_issue(plan) {
            worktree::block_binding(&mut plan["deliveryBinding"], "verify", reason);
            self.publish_isolation_result(plan)?;
            return Err(ProjectError::code("ISOLATION_BLOCKED"));
        }
        Ok(())
    }

    pub(super) fn execution_isolation_issue(&self, plan: &Value) -> Option<&'static str> {
        let binding = &plan["deliveryBinding"];
        let is_worktree = binding["executionIsolation"] == "worktree";
        let target_current = plan["originWorkspacePath"]
            .as_str()
            .is_some_and(|workspace| {
                let workspace = Path::new(workspace);
                let scope = plan["delegationOrigin"]["workspaceId"]
                    .as_str()
                    .unwrap_or_default();
                self.workspace_binding_current(scope, workspace)
                    && worktree::verify_target(&self.data_home, workspace, binding)
            });
        let target_required = binding["repoKey"].is_string()
            || (binding["requestedIsolation"] == "auto"
                && plan["delegationOrigin"]["readOnly"] != true
                && plan["delegationOrigin"]["workerConversationId"].is_null());
        let check_root = target_required || plan["delegationOrigin"]["readOnly"] != true;
        let unverified = binding["requestedIsolation"].is_string()
            && (!matches!(
                binding["effectiveIsolation"].as_str(),
                Some("worktree" | "none")
            ) || binding["effectiveIsolation"] != binding["executionIsolation"]
                || (check_root
                    && (binding["executionRoot"] != plan["targetWorkspacePath"]
                        || !binding["executionRoot"].is_string())));
        if target_required && !target_current {
            Some("target_not_authorized")
        } else if unverified {
            Some("isolation_binding_unverified")
        } else if is_worktree
            && (!worktree::verify_binding(binding)
                || plan["targetWorkspacePath"] != binding["worktreePath"])
        {
            Some("worktree_identity_mismatch")
        } else {
            None
        }
    }

    pub(super) fn open_plan_approval(&self, plan: &Value) -> Result<(), ProjectError> {
        let origin = &plan["delegationOrigin"];
        let Some(approval_id) = origin["planApprovalId"].as_str() else {
            return Ok(());
        };
        let plan_id = plan["planId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?;
        let digest = format!("{:x}", Sha256::digest(plan_id.as_bytes()));
        self.approvals.open(
            &HostApproval {
                approval_id,
                workspace_id: origin["workspaceId"].as_str(),
                conversation_id: origin["sessionId"].as_str().unwrap_or_default(),
                stream_id: origin["executionGeneration"].as_str().unwrap_or_default(),
                plan_id: Some(plan_id),
                session_id: origin["sessionId"].as_str(),
                capability_id: "goal.plan",
                args_digest: &digest,
                policy_revision: "1",
                created_at: plan["updatedAt"].as_str().unwrap_or_default(),
                deadline_at: None,
            },
            None,
        )?;
        Ok(())
    }

    pub(super) fn apply_isolation_result(plan: &mut Value) {
        let at = now_iso();
        plan["updatedAt"] = json!(at);
        plan["version"] = json!(plan["version"].as_u64().unwrap_or(1).saturating_add(1));
        plan["targetWorkspacePath"] = plan["deliveryBinding"]["executionRoot"].clone();
        let diagnostic = &plan["deliveryBinding"]["isolationDiagnostic"];
        if diagnostic.is_object() {
            let reason = diagnostic["reasonCode"].clone();
            plan["status"] = json!("paused");
            plan["delegationOrigin"]["phase"] = if reason == "execution_resource_waiting" {
                json!("queued")
            } else {
                json!("blocked")
            };
            plan["runner"]["status"] = json!("blocked");
            plan["runner"]["blockedReason"] = reason;
            if let Some(task) = plan["tasks"]
                .as_array_mut()
                .and_then(|tasks| tasks.first_mut())
                && task["status"] == "pending"
            {
                task["status"] = json!("blocked");
                plan["progress"]["blocked"] = json!(1);
            }
        } else {
            let approval = plan["workflowKind"] == "plan_approval"
                && plan["approval"]["decision"] != "approved";
            if approval && plan["delegationOrigin"]["planApprovalId"].is_null() {
                plan["delegationOrigin"]["planApprovalId"] = json!(format!(
                    "plan:{}",
                    plan["planId"].as_str().unwrap_or_default()
                ));
            }
            plan["status"] = json!(if approval {
                "awaiting_approval"
            } else {
                "accepted"
            });
            plan["delegationOrigin"]["phase"] =
                json!(if plan["delegationOrigin"]["parentDispatch"].is_object() {
                    "coordination_dispatch_pending"
                } else if approval {
                    "awaiting_approval"
                } else {
                    "queued"
                });
            plan["runner"]["blockedReason"] = Value::Null;
            plan["runner"]["status"] = json!("idle");
            if let Some(task) = plan["tasks"]
                .as_array_mut()
                .and_then(|tasks| tasks.first_mut())
                && task["status"] == "blocked"
            {
                task["status"] = json!("pending");
                plan["progress"]["blocked"] = json!(0);
            }
        }
    }
    pub(super) fn publish_isolation_result(&self, plan: &mut Value) -> Result<(), ProjectError> {
        Self::apply_isolation_result(plan);
        self.write_plan(plan)?;
        if plan["status"] == "awaiting_approval" {
            self.open_plan_approval(plan)?;
        }
        Ok(())
    }

    pub(super) fn retry_resource_waiting_preparation(
        &self,
        plan: &mut Value,
    ) -> Result<(), ProjectError> {
        let path = plan["originWorkspacePath"]
            .as_str()
            .map(PathBuf::from)
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?;
        let workspace = plan["delegationOrigin"]["workspaceId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?;
        let id = plan["planId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?
            .to_owned();
        let reuse_only = plan["delegationOrigin"]["workerConversationId"].is_string();
        let authorized = self.workspace_binding_current(workspace, &path);
        let binding = &mut plan["deliveryBinding"];
        if authorized && worktree::verify_target(&self.data_home, &path, binding) {
            self.worktrees.prepare_bound(&id, binding, reuse_only);
            if binding["isolationDiagnostic"]["reasonCode"] == "execution_resource_waiting" {
                return Ok(());
            }
        } else {
            worktree::block_binding(binding, "verify", "target_not_authorized");
        }
        self.publish_isolation_result(plan)?;
        self.finish_parent_dispatch(plan)
    }

    fn retry_isolation_locked(
        &self,
        plan: &mut Value,
        workspace: &Path,
        target_repo: Option<&str>,
        base_ref: Option<&str>,
        matter: Option<crate::matter::RunBinding>,
    ) -> Result<WorkSessionSummary, ProjectError> {
        let origin = &plan["delegationOrigin"];
        self.authorize_plan(plan)?;
        if origin["phase"] != "blocked"
            || origin["supersededBy"].is_string()
            || origin["matterId"].as_str()
                != matter.as_ref().map(|binding| binding.matter_id.as_str())
            || plan["originWorkspacePath"]
                .as_str()
                .and_then(|path| fs::canonicalize(path).ok())
                .zip(workspace.canonicalize().ok())
                .is_none_or(|(old, current)| old != current)
        {
            return Err(ProjectError::code("isolation_retry_scope_changed"));
        }
        let workspace_id = origin["workspaceId"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let plan_id = plan["planId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?
            .to_owned();
        if !self.workspace_binding_current(&workspace_id, workspace) {
            return Err(ProjectError::code("isolation_retry_scope_changed"));
        }
        let prior = &plan["deliveryBinding"];
        if prior["requestedIsolation"].is_null()
            && prior["priorWorktreePath"].is_string()
            && target_repo.is_none()
            && base_ref.is_none()
        {
            let mut restored = prior.clone();
            restored["worktreePath"] = prior["priorWorktreePath"].clone();
            if worktree::verify_binding(&restored) {
                restored["executionIsolation"] = json!("worktree");
                restored["executionRoot"] = restored["worktreePath"].clone();
                if let Some(fields) = restored.as_object_mut() {
                    fields.remove("isolationDiagnostic");
                    fields.remove("priorWorktreePath");
                }
                plan["deliveryBinding"] = restored;
                if let Some(binding) = &matter {
                    binding.apply(&mut plan["delegationOrigin"]);
                }
                self.publish_isolation_result(plan)?;
            }
            return Ok(self.summarize(plan));
        }
        let requested = prior["requestedIsolation"]
            .as_str()
            .ok_or_else(|| ProjectError::code("isolation_binding_missing"))?;
        let review_commit = matter
            .as_ref()
            .and_then(|binding| binding.review_commit.as_deref());
        if prior["taskBranch"].is_string() {
            if target_repo.is_some_and(|key| prior["repoKey"] != key)
                || base_ref.is_some_and(|reference| prior["baseRef"] != reference)
                || review_commit.is_some_and(|commit| {
                    prior["baseSha"]
                        .as_str()
                        .is_none_or(|prior| !prior.eq_ignore_ascii_case(commit))
                })
            {
                worktree::block_binding(
                    &mut plan["deliveryBinding"],
                    "verify",
                    "isolation_binding_frozen",
                );
                if let Some(binding) = &matter {
                    binding.apply(&mut plan["delegationOrigin"]);
                }
                self.publish_isolation_result(plan)?;
                return Ok(self.summarize(plan));
            }
        } else if (requested == "none" || plan["delegationOrigin"]["readOnly"] == true)
            && target_repo.is_none()
            && base_ref.is_none()
            && review_commit.is_none()
            && !prior["repoKey"].is_string()
            && !prior["isolationDiagnostic"]["repoInput"].is_string()
            && !prior["pendingReviewCommit"].is_string()
            && !prior["pendingBaseRef"].is_string()
            && requested != "worktree"
        {
            worktree::workbench::guard_path(&self.data_home, workspace, Path::new(""), "")?;
            plan["deliveryBinding"] = worktree::in_place_binding(requested, workspace);
        } else {
            let target_repo = target_repo
                .or_else(|| prior["repoKey"].as_str())
                .or_else(|| prior["isolationDiagnostic"]["repoInput"].as_str());
            let recorded = base_ref
                .or_else(|| prior["pendingBaseRef"].as_str())
                .or_else(|| prior["baseRef"].as_str())
                .map(str::trim)
                .filter(|reference| !reference.is_empty());
            let stored = if recorded.is_none() {
                crate::git_baselines::read_repo_default_base(
                    &self.data_home,
                    &workspace_id,
                    target_repo.unwrap_or("."),
                )
            } else {
                None
            };
            let chosen = recorded.map(str::to_owned).or(stored);
            let base_ref = chosen.as_deref();
            let base = review_commit
                .or_else(|| prior["pendingReviewCommit"].as_str())
                .map_or(Baseline::Named(base_ref), Baseline::Frozen);
            let admission = if plan["delegationOrigin"]["readOnly"] == true {
                "none"
            } else {
                requested
            };
            let mut binding = self.worktrees.bind(
                &plan_id,
                workspace,
                plan["title"].as_str().unwrap_or("task"),
                admission,
                target_repo,
                base,
            );
            binding["requestedIsolation"] = json!(requested);
            plan["deliveryBinding"] = binding;
        }
        if let Some(binding) = &matter {
            binding.apply(&mut plan["delegationOrigin"]);
        }
        if let Some(binding) = &matter
            && plan["preparationAttempt"].is_u64()
        {
            self.prepare_worker(plan, binding)?;
            return Ok(self.summarize(plan));
        }
        self.write_plan(plan)?;
        if plan["deliveryBinding"]["taskBranch"].is_string() {
            let reuse_only = plan["delegationOrigin"]["workerConversationId"].is_string();
            let binding = &mut plan["deliveryBinding"];
            if worktree::verify_target(&self.data_home, workspace, binding) {
                self.worktrees.prepare_bound(&plan_id, binding, reuse_only);
            } else {
                worktree::block_binding(binding, "verify", "target_not_authorized");
            }
        }
        self.publish_isolation_result(plan)?;
        self.finish_parent_dispatch(plan)?;
        let all_plans = self.list_workspace_plans(&workspace_id);
        let _ = self.scheduler.reconcile(&workspace_id, &all_plans);
        Ok(self.summarize(plan))
    }

    pub(crate) fn retry_bot_isolation(
        &self,
        state: &crate::provider::TurnExecutionState,
        session: &str,
        expected_revision: u64,
        target_repo: Option<&str>,
        base_ref: Option<&str>,
    ) -> Result<(WorkSessionSummary, bool), ProjectError> {
        if !state.holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        if state.matter.target.is_some() {
            return Err(ProjectError::code("USE_DISPATCH_MATTER_RUN"));
        }
        let _transition = self.transition_lock()?;
        let mut plan = self.plan_for_bot(&state.workspace_id, &state.conversation_id, session)?;
        if plan["delegationOrigin"]["matterId"].is_string() {
            return Err(ProjectError::code("USE_DISPATCH_MATTER_RUN"));
        }
        if plan["version"].as_u64() != Some(expected_revision)
            || plan["delegationOrigin"]["phase"] != "blocked"
        {
            return Ok((self.summarize(&plan), false));
        }
        if state.current_input_anchors.is_empty() {
            if state.kind != "wake" {
                return Err(ProjectError::code("current_user_required"));
            }
            self.check_recovery_gates(&plan)?;
            let anchors = self.summarize(&plan).anchor_message_ids;
            let messages = crate::read_full_conversation_messages(
                &self.conversations,
                &state.conversation_id,
            )?;
            if anchors.is_empty()
                || !anchors.iter().all(|anchor| {
                    messages.iter().any(|message| {
                        message["id"] == *anchor
                            && message["role"] == "user"
                            && message["kind"] == "user_input"
                    })
                })
            {
                return Err(ProjectError::code("invalid_anchor"));
            }
        }
        let summary = self.retry_isolation_locked(
            &mut plan,
            &state.workspace_path,
            target_repo,
            base_ref,
            None,
        )?;
        let queued = summary.phase == "queued";
        Ok((summary, queued))
    }

    pub(crate) fn retry_matter_isolation(
        &self,
        workspace_id: &str,
        session_id: &str,
        expected_epoch: u64,
        workspace: &Path,
        selection: (Option<&str>, Option<&str>),
        matter: crate::matter::RunBinding,
    ) -> Result<WorkSessionSummary, ProjectError> {
        let _transition = self.transition_lock()?;
        let mut plan = self
            .find_plan_by_session(workspace_id, session_id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let origin = &plan["delegationOrigin"];
        if origin["followUpEpoch"].as_u64().unwrap_or_default() != expected_epoch
            || origin["matterBriefRevision"].as_u64() != Some(matter.brief_revision)
        {
            return Err(ProjectError::code("follow_up_claimed"));
        }
        self.retry_isolation_locked(&mut plan, workspace, selection.0, selection.1, Some(matter))
    }
}

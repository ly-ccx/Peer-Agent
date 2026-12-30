//! Stop proof, verification receipts and durable Git operation reconciliation.
use super::*;
use crate::worktree::{CleanupIntent, MergeIntent};

mod card;
mod claims;
mod delivery;
mod gc;
mod legacy;
mod owner;
mod resources;
pub(super) use resources::project_lifecycle;
mod review;

pub use gc::{DEFAULT_WORKTREE_GC_MIN_IDLE_SECS, WorktreeGcSweepReport};

pub(crate) const WORKTREE_WRITE_RECONCILIATION: &str = "worktree_write_reconciliation_required";

pub(crate) fn worktree_write_reconciliation_pending(plan: &Value) -> bool {
    plan["runner"]["blockedReason"] == WORKTREE_WRITE_RECONCILIATION
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum WorktreeAction {
    BaseMerge {
        merge: MergeIntent,
        branch: String,
        path: PathBuf,
    },
    Publish {
        incoming: String,
    },
    Handoff {
        merge: MergeIntent,
    },
    Cleanup {
        cleanup: CleanupIntent,
        #[serde(rename = "changedFiles")]
        changed_files: Vec<String>,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct WorktreeOperation {
    operation_id: String,
    binding_identity: String,
    repo_common_dir: PathBuf,
    generation: Value,
    started_at: String,
    action: WorktreeAction,
    #[serde(default)]
    dispatch_allowed: bool,
    #[serde(default)]
    merge_process_stopped: bool,
    #[serde(default)]
    verified_receipt: Option<Value>,
}

struct MatterCleanup<'a> {
    matter_id: &'a str,
    // Only matter_cancel can retire the branch. Its force flag selects policy.
    retire_branch: Option<bool>,
    directory_identity: Option<&'a str>,
}

fn cleanup_tree(binding: &Value, matter: bool) -> &Value {
    if matter && binding["worktreePath"].is_null() {
        &binding["priorWorktreePath"]
    } else {
        &binding["worktreePath"]
    }
}

fn operation_generation(plan: &Value) -> Value {
    json!([
        plan["delegationOrigin"]["executionGeneration"],
        plan["delegationOrigin"]["followUpEpoch"],
        plan["delegationOrigin"]["workerConversationId"],
    ])
}

fn stop(reason: &'static str, detail: &'static str) -> HandoffOutcome {
    HandoffOutcome::Stopped {
        reason,
        detail: detail.to_owned(),
        diagnostics: Value::Null,
    }
}

impl SessionSupervisor {
    pub(crate) fn worktree_handle_from_plan(
        &self,
        plan: &Value,
        require_tree: bool,
    ) -> Result<Option<WorktreeHandle>, ProjectError> {
        self.worktree_handle_at(plan, &plan["deliveryBinding"]["worktreePath"], require_tree)
    }

    fn worktree_handle_at(
        &self,
        plan: &Value,
        tree: &Value,
        require_tree: bool,
    ) -> Result<Option<WorktreeHandle>, ProjectError> {
        let binding = &plan["deliveryBinding"];
        let Some(tree) = tree.as_str().filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        let get_path = |key| {
            binding[key]
                .as_str()
                .map(PathBuf::from)
                .ok_or_else(|| ProjectError::code("INVALID_PLAN"))
        };
        let workspace_id = plan["delegationOrigin"]["workspaceId"]
            .as_str()
            .unwrap_or_default();
        let repo = get_path("targetWorkspacePath")?;
        let origin = plan["originWorkspacePath"]
            .as_str()
            .map_or(repo.as_path(), Path::new);
        if !self.workspace_binding_current(workspace_id, origin)
            || !worktree::verify_target(&self.data_home, origin, binding)
            || (require_tree && !worktree::verify_binding(binding))
        {
            return Err(ProjectError::code("ISOLATION_BLOCKED"));
        }
        let field = |key| {
            binding[key]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| ProjectError::code("INVALID_PLAN"))
        };
        Ok(Some(WorktreeHandle {
            workspace_path: origin.to_owned(),
            worktree_path: PathBuf::from(tree),
            repository_root: repo,
            branch: field("branch")?,
            target_branch: binding["targetBranch"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            baseline_commit: field("baselineCommit")?,
        }))
    }

    fn paused_or_unknown_write(&self, plan: &Value) -> Result<bool, ProjectError> {
        if worktree_write_reconciliation_pending(plan) {
            return Ok(true);
        }
        self.has_unsettled_write(plan)
    }

    pub(super) fn has_unsettled_write(&self, plan: &Value) -> Result<bool, ProjectError> {
        let origin = &plan["delegationOrigin"];
        let recovery = &plan["worktreeWriteRecovery"];
        let recovered_unknown = recovery["priorBlockedReason"] == "execution_outcome_unknown"
            && recovery["disposition"] == "discard"
            && recovery["priorExecutionGeneration"] == origin["executionGeneration"]
            && plan["worktreeCleanup"]["status"] == "cleaned";
        if matches!(
            plan["runner"]["blockedReason"].as_str(),
            Some(
                "execution_outcome_unknown"
                    | "cancelled_outcome_unknown"
                    | "coordination_reconciliation_required"
            )
        ) || (origin["runtimeOutcome"] == "unknown" && !recovered_unknown)
            || origin["phase"] == "awaiting_outcome"
            || matches!(
                origin["cancellation"]["phase"].as_str(),
                Some("stopping" | "awaiting_outcome")
            )
            || matches!(
                origin["takeover"]["phase"].as_str(),
                Some("stopping" | "awaiting_outcome")
            )
            || matches!(
                derive_session_status(plan).as_str(),
                "stopping" | "awaiting_outcome" | "interrupted" | "verifying"
            )
        {
            return Ok(true);
        }
        self.has_unsettled_conversation_write(plan)
    }

    fn has_unsettled_conversation_write(&self, plan: &Value) -> Result<bool, ProjectError> {
        for id in ["workerConversationId", "verifierConversationId"]
            .into_iter()
            .filter_map(|key| plan["delegationOrigin"][key].as_str())
            .filter(|id| !id.is_empty())
        {
            match self.conversations.read_conversation_execution(id) {
                // Missing provider token counts or uncommitted usage accounting do not
                // imply an outstanding write once a valid stop observation confirms
                // runner idle, admission closed, zero pending tools, and zero handles.
                Ok(Some(run))
                    if !run.permits_new_run()
                        && !(run.valid()
                            && run.stop.is_some()
                            && run.pending_tools.is_empty()
                            && run.handles.is_empty()) =>
                {
                    return Ok(true);
                }
                Ok(_) | Err(peer_store::StoreError::NotFound) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(false)
    }

    pub(crate) fn has_live_host_execution(&self, plan: &Value) -> bool {
        self.has_live_episode(plan)
            || self.verifying_sessions.lock().map_or(true, |active| {
                plan["delegationOrigin"]["sessionId"]
                    .as_str()
                    .is_some_and(|sid| active.contains_key(sid))
            })
    }

    fn native_worker_stop_confirmed(&self, plan: &Value) -> Result<bool, ProjectError> {
        let origin = &plan["delegationOrigin"];
        let admission = &origin["runtimeAdmission"]["identity"];
        let Some(worker) = origin["workerConversationId"].as_str() else {
            return Ok(false);
        };
        if external_worker::external(plan)
            || origin["runtimeAdmission"]["generation"] != origin["executionGeneration"]
            || !origin["executionGeneration"].is_string()
            || origin["runtimeAdmission"]["epoch"].as_u64()
                != Some(origin["followUpEpoch"].as_u64().unwrap_or(0))
            || admission["runRuntimeKind"] != "peer"
            || admission["runId"] != plan["planId"]
            || !admission["attemptId"].is_string()
        {
            return Ok(false);
        }
        Ok(self
            .conversations
            .read_conversation_execution(worker)?
            .is_some_and(|run| {
                run.engine == "peer-native"
                    && run.permits_new_run()
                    && !run.unknown_usage
                    && run.attribution["runtimeKind"] == "peer"
                    && run.attribution["runId"] == plan["planId"]
                    && run.attribution["attemptId"] == admission["attemptId"]
            }))
    }

    fn matter_write_discard_required(&self, plan: &Value) -> Result<bool, ProjectError> {
        let pending = worktree_write_reconciliation_pending(plan);
        let origin = &plan["delegationOrigin"];
        // A scope check can fail a native episode while its conversation has a
        // durable stop observation for the same admitted attempt.
        let stale_scope_failure = plan["runner"]["blockedReason"] == "execution_outcome_unknown"
            && plan["failure"]["code"] == "write_scope_changed"
            && origin["runtimeOutcome"] == "unknown"
            && matches!(plan["status"].as_str(), Some("failed" | "cancelled"))
            && session_execution_ended(plan)
            && self.native_worker_stop_confirmed(plan)?;
        let interrupted = plan["status"] == "interrupted" || plan["legacyInterrupted"] == true;
        let stopped_interruption = interrupted
            && (origin["phase"] == "interrupted" || plan["legacyInterrupted"] == true)
            && (pending || plan["runner"]["blockedReason"].is_null())
            && origin["runtimeOutcome"] != "unknown"
            && self.native_worker_stop_confirmed(plan)?;
        let unsettled = if stale_scope_failure || stopped_interruption {
            self.has_unsettled_conversation_write(plan)?
        } else {
            let recovery = &plan["worktreeWriteRecovery"];
            let recovered_unknown = recovery["priorBlockedReason"] == "execution_outcome_unknown"
                && recovery["disposition"] == "discard"
                && recovery["priorExecutionGeneration"] == origin["executionGeneration"]
                && plan["worktreeCleanup"]["status"] == "cleaned";
            interrupted
                || (origin["runtimeOutcome"] == "unknown" && !recovered_unknown)
                || self.has_unsettled_write(plan)?
        };
        if unsettled
            || (origin["cancellation"].is_object()
                && origin["cancellation"]["phase"] != "completed")
            || matches!(
                origin["takeover"]["phase"].as_str(),
                Some("stopping" | "awaiting_outcome")
            )
            || plan["deliveryHandoff"]["status"] == "reconciling"
        {
            let reason = if unsettled {
                "Worker or verifier execution has no confirmed stop or still has unresolved writes."
            } else if plan["deliveryHandoff"]["status"] == "reconciling" {
                "The host is still reconciling delivery."
            } else {
                "Cancellation or takeover has not confirmed the previous writer stopped."
            };
            return Err(ProjectError::new(
                "worktree_cleanup_reconciliation_required",
                reason,
            ));
        }
        Ok(pending || stale_scope_failure || stopped_interruption)
    }

    /// The resume and discard controls call this under the plan transition lock.
    /// A clean Git tree does not settle pending tool calls or resource claims.
    pub(super) fn reconcile_interrupted_write(
        &self,
        plan: &mut Value,
        discard: bool,
    ) -> Result<(), ProjectError> {
        let blocked = || ProjectError::code(WORKTREE_WRITE_RECONCILIATION);
        let binding = &plan["deliveryBinding"];
        let origin = &plan["delegationOrigin"];
        if !plan["worktreeOperation"].is_null()
            || plan["worktreeCleanup"]["status"] == "cleaned"
            || binding["isolationDiagnostic"].is_object()
            || origin["supersededBy"].is_string()
            || origin["takeover"].is_object()
            || (origin["cancellation"].is_object()
                && origin["cancellation"]["phase"] != "completed")
            || self.execution_isolation_issue(plan).is_some()
            || self.has_unsettled_write(plan)?
        {
            return Err(blocked());
        }
        let root = binding["executionRoot"]
            .as_str()
            .map(Path::new)
            .ok_or_else(blocked)?;
        let workspace = plan["originWorkspacePath"]
            .as_str()
            .map(Path::new)
            .ok_or_else(blocked)?;
        let workspace_id = origin["workspaceId"].as_str().ok_or_else(blocked)?;
        if root.canonicalize().as_deref().ok() != Some(root)
            || !self.workspace_binding_current(workspace_id, workspace)
            || !worktree::verify_target(&self.data_home, workspace, binding)
        {
            return Err(blocked());
        }
        let tree = self.worktree_handle_from_plan(plan, true)?;
        let _common = if let Some(handle) = &tree {
            let common = GoalWorktreeAdapter::canonical_common(handle)?;
            let lock = self.worktrees.common_lock(&common)?;
            if self.other_pending_operation(plan, &common)
                || !self.worktrees.worktree_is_clean(handle)?
            {
                return Err(blocked());
            }
            Some(lock)
        } else {
            let in_place = binding["repoRoot"]
                .as_str()
                .map(PathBuf::from)
                .unwrap_or(workspace.canonicalize().map_err(|_| blocked())?);
            if discard || root != in_place {
                return Err(blocked());
            }
            None
        };
        let scopes = [peer_protocol::ExecutionResourceScope::Directory {
            path: root.to_str().ok_or_else(blocked)?.to_owned(),
        }];
        let blocker = peer_store::ExecutionResourceStore::open_or_initialize(&self.data_home)
            .and_then(|store| store.inspect_owned_resources(&scopes))
            .map_err(|error| ProjectError::code(error.code()))?;
        if blocker.is_some() {
            return Err(blocked());
        }
        let continuation = !discard && self.load_worker_checkpoint(plan)?.is_some();
        plan["worktreeWriteRecovery"] = json!({
            "resolvedAt":now_iso(),
            "disposition":if discard { "discard" } else { "resume" },
            "priorWorkerConversationId":origin["workerConversationId"],
            "priorExecutionGeneration":origin["executionGeneration"],
            "continuedFromCheckpoint":continuation,
        });
        plan["runner"]["blockedReason"] = Value::Null;
        if discard {
            plan["status"] = json!("cancelled");
            plan["delegationOrigin"]["phase"] = json!("cancelled");
            plan["runner"]["status"] = json!("cancelled");
        } else {
            plan["runner"]["status"] = json!("paused");
            plan["runner"]["interruption"] = Value::Null;
            plan["runner"]["waitingOnUser"] = Value::Null;
            plan["delegationOrigin"]["executionGeneration"] =
                json!(uuid::Uuid::new_v4().to_string());
            plan["delegationOrigin"]["continueWorkerConversation"] = json!(continuation);
        }
        Ok(())
    }

    fn other_pending_operation(&self, plan: &Value, common: &Path) -> bool {
        self.all_delegated_summaries()
            .iter()
            .filter(|row| plan["planId"] != row.plan_id)
            .filter_map(|row| self.read_plan(&row.plan_id).ok())
            .any(|other| {
                other["worktreeOperation"]["repoCommonDir"]
                    .as_str()
                    .map(Path::new)
                    == Some(common)
            })
    }

    fn merge_receipt(plan: &Value, outcome: &HandoffOutcome) -> Value {
        let at = now_iso();
        let mut receipt = match outcome {
            HandoffOutcome::Merged { commit_sha } => {
                json!({"status":"delivered", "commitSha":commit_sha, "updatedAt":at})
            }
            HandoffOutcome::NothingToMerge => json!({"status":"nothing_to_merge", "updatedAt":at}),
            HandoffOutcome::Stopped { reason, detail, .. } => json!({
                "status":if *reason == "handoff_reconciliation_required" { "reconciling" } else { "stopped" },
                "reason":reason, "stoppedReason":reason, "detail":detail, "updatedAt":at,
            }),
        };
        if let HandoffOutcome::Stopped {
            diagnostics: Value::Object(fields),
            ..
        } = outcome
        {
            receipt.as_object_mut().unwrap().extend(fields.clone());
        }
        crate::acceptance::with_handoff_binding(receipt, &plan["deliveryBinding"])
    }

    pub fn handoff_worktree(
        &self,
        workspace_id: &str,
        session_id: &str,
        holds_lease: bool,
    ) -> Result<HandoffOutcome, ProjectError> {
        if !holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let _transition = self.transition_lock()?;
        self.handoff_locked(workspace_id, session_id, false)
    }

    fn handoff_locked(
        &self,
        workspace_id: &str,
        session_id: &str,
        recheck: bool,
    ) -> Result<HandoffOutcome, ProjectError> {
        let mut plan = self
            .find_plan_by_session(workspace_id, session_id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        self.load_worktree_state(&mut plan)?;
        self.authorize_plan(&plan)?;
        let Some(accepted_at) = plan["resultAcceptance"]["acceptedAt"].as_str() else {
            return Ok(stop(
                "acceptance_required",
                "Accept the session result before merging the worktree.",
            ));
        };
        if !plan["worktreeOperation"].is_null() {
            return Ok(stop(
                "handoff_reconciliation_required",
                "A previous worktree operation still needs reconciliation.",
            ));
        }
        if matches!(
            plan["deliveryHandoff"]["status"].as_str(),
            Some("closed_external" | "published_branch")
        ) {
            return Ok(HandoffOutcome::NothingToMerge);
        }
        if plan["deliveryHandoff"]["status"] == "delivered"
            && let Some(sha) = plan["deliveryHandoff"]["commitSha"].as_str()
        {
            return Ok(HandoffOutcome::Merged {
                commit_sha: sha.into(),
            });
        }
        if plan["worktreeCleanup"]["status"] == "cleaned" {
            return Ok(stop(
                "worktree_already_cleaned",
                "The task worktree was already removed.",
            ));
        }
        if !recheck
            && plan["handoffRepair"]["targetTip"].is_string()
            && (plan["delegationOrigin"]["handoffAuthorizedAt"].is_null()
                || plan["delegationOrigin"]["handoffAuthorizedTargetTip"]
                    != plan["deliveryBinding"]["expectedTargetTip"])
        {
            return Ok(stop(
                "handoff_confirmation_required",
                "Approve the new handoff after the task repairs and verifies the result.",
            ));
        }
        if !session_execution_ended(&plan) || self.paused_or_unknown_write(&plan)? {
            return Ok(stop(
                "execution_stop_unconfirmed",
                "Wait for the task and its effects to settle before merging.",
            ));
        }
        let Some(handle) = self.worktree_handle_from_plan(&plan, true)? else {
            return Ok(HandoffOutcome::NothingToMerge);
        };
        let common = GoalWorktreeAdapter::canonical_common(&handle)?;
        let _common = self.worktrees.common_lock(&common)?;
        if self.other_pending_operation(&plan, &common) {
            return Ok(stop(
                "worktree_resource_busy",
                "The task or target has an active resource claim.",
            ));
        }
        let binding = &plan["deliveryBinding"];
        if let Some(base) = binding["baseRef"]
            .as_str()
            .and_then(worktree::expected_branch)
            && worktree::current_branch(&handle.repository_root)
                .ok()
                .flatten()
                .as_deref()
                != Some(base)
        {
            let outcome = stop(
                "target_branch_mismatch",
                "The checkout is on a different branch.",
            );
            let mut receipt = Self::merge_receipt(&plan, &outcome);
            worktree::diagnose(binding, &mut receipt);
            plan["deliveryHandoff"] = receipt;
            self.persist_worktree_state(&mut plan, None)?;
            return Ok(outcome);
        }
        let before = binding["expectedTargetTip"]
            .as_str()
            .or_else(|| binding["targetTip"].as_str())
            .or_else(|| {
                (binding["baseRef"] == "HEAD" || binding["requestedIsolation"].is_null())
                    .then_some(handle.baseline_commit.as_str())
            })
            .unwrap_or_default();
        let approved_at = plan["delegationOrigin"]["handoffAuthorizedAt"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(now_iso);
        if let Some(outcome) = self.worktrees.preflight_worktree_merge_state(&handle)? {
            plan["deliveryHandoff"] = Self::merge_receipt(&plan, &outcome);
            plan["updatedAt"] = json!(now_iso());
            self.persist_worktree_state(&mut plan, None)?;
            return Ok(outcome);
        }
        if !self.current_write_verdict(&plan) {
            return Err(ProjectError::code("verification_required"));
        }
        let reviewed = self
            .reviewed_commit(&plan, accepted_at, &approved_at)
            .unwrap_or_default();
        let merge = match self.worktrees.plan_merge(&handle, before, &reviewed)? {
            Ok(_) if recheck => {
                return Ok(stop(
                    "handoff_confirmation_required",
                    "Target checks passed. Confirm the merge.",
                ));
            }
            Ok(merge) => merge,
            Err(outcome) => {
                plan["deliveryHandoff"] = Self::merge_receipt(&plan, &outcome);
                plan["updatedAt"] = json!(now_iso());
                self.persist_worktree_state(&mut plan, None)?;
                return Ok(outcome);
            }
        };
        self.begin_worktree_operation(
            &mut plan,
            common,
            WorktreeAction::Handoff {
                merge: merge.clone(),
            },
        )?;
        let outcome = if self
            .reserve_worktree_operation(&plan, &[&handle.worktree_path, &handle.repository_root])?
        {
            let operation_id = plan["worktreeOperation"]["operationId"]
                .as_str()
                .unwrap_or_default();
            let scanned = crate::worktree::scan_handoff(
                &self.data_home,
                &handle,
                &merge,
                peer_runtime::sandbox_runtime::LifecycleIdentity {
                    run: plan["planId"].as_str().unwrap_or_default(),
                    attempt: &merge.incoming,
                    lease: operation_id,
                    effect: operation_id,
                },
            );
            match scanned {
                Ok(()) => {
                    self.allow_worktree_dispatch(&mut plan)?;
                    self.worktrees.merge(&handle, &merge)
                }
                Err(reason) => stop(
                    reason,
                    "The handoff policy rejected the frozen Git objects.",
                ),
            }
        } else {
            stop(
                "worktree_resource_busy",
                "The task or target has an active resource claim.",
            )
        };
        let receipt = Self::merge_receipt(&plan, &outcome);
        plan["deliveryHandoff"] = receipt.clone();
        if receipt["status"] == "reconciling" {
            plan["worktreeOperation"]["mergeProcessStopped"] = json!(true);
            self.persist_worktree_state(&mut plan, None)?;
            self.protect_worktree_operation(&plan)?;
        } else {
            self.finish_worktree_operation(&mut plan, &receipt)?;
        }
        Ok(outcome)
    }

    pub fn discard_worktree(
        &self,
        workspace_id: &str,
        session_id: &str,
        holds_lease: bool,
    ) -> Result<bool, ProjectError> {
        self.cleanup_worktree(workspace_id, session_id, holds_lease, true)
    }

    /// Retire a stopped, reviewable tree. The separate discard entry explicitly
    /// abandons a clean result that has not reached review.
    pub fn cleanup_worktree(
        &self,
        workspace_id: &str,
        session_id: &str,
        holds_lease: bool,
        discard: bool,
    ) -> Result<bool, ProjectError> {
        self.cleanup_bound_worktree(workspace_id, session_id, holds_lease, discard, None)
            .map(|receipt| receipt.is_some())
    }

    pub(crate) fn cleanup_matter_worktree(
        &self,
        workspace_id: &str,
        session_id: &str,
        matter_id: &str,
        holds_lease: bool,
        retire_branch: Option<bool>,
        directory_identity: Option<&str>,
    ) -> Result<Option<Value>, ProjectError> {
        self.cleanup_bound_worktree(
            workspace_id,
            session_id,
            holds_lease,
            true,
            Some(MatterCleanup {
                matter_id,
                retire_branch,
                directory_identity,
            }),
        )
    }

    fn cleanup_bound_worktree(
        &self,
        workspace_id: &str,
        session_id: &str,
        holds_lease: bool,
        discard: bool,
        matter: Option<MatterCleanup<'_>>,
    ) -> Result<Option<Value>, ProjectError> {
        if !holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let _transition = self.transition_lock()?;
        self.cleanup_locked(workspace_id, session_id, discard, matter)
    }

    fn cleanup_locked(
        &self,
        workspace_id: &str,
        session_id: &str,
        discard: bool,
        matter: Option<MatterCleanup<'_>>,
    ) -> Result<Option<Value>, ProjectError> {
        let mut plan = match self.find_plan_by_session(workspace_id, session_id) {
            Some(mut plan) => {
                self.load_worktree_state(&mut plan)?;
                plan
            }
            None if matter.is_some() => self.legacy_cleanup_projection(workspace_id, session_id)?,
            None => return Err(ProjectError::code("NOT_FOUND")),
        };
        self.recheck_legacy_cleanup(&plan)?;
        self.authorize_plan(&plan)?;
        let retiring_branch = matter
            .as_ref()
            .is_some_and(|target| target.retire_branch.is_some());
        if let Some(target) = &matter {
            if plan["delegationOrigin"]["matterId"] != target.matter_id
                || plan["delegationOrigin"]["workspaceId"] != workspace_id
            {
                return Err(ProjectError::code("UNSAFE_WORKTREE_PATH"));
            }
            if retiring_branch && !cleanup_tree(&plan["deliveryBinding"], true).is_string() {
                return Ok(None);
            }
        }
        if matter.is_none() && discard && worktree_write_reconciliation_pending(&plan) {
            self.reconcile_interrupted_write(&mut plan, true)?;
        }
        if !plan["worktreeOperation"].is_null() {
            return Err(ProjectError::code(
                "worktree_cleanup_reconciliation_required",
            ));
        }
        let reconcile_write = if retiring_branch {
            self.matter_write_discard_required(&plan)?
        } else {
            if self.paused_or_unknown_write(&plan)? {
                return Err(ProjectError::code(
                    "worktree_cleanup_reconciliation_required",
                ));
            }
            false
        };
        let force = matter
            .as_ref()
            .is_some_and(|target| target.retire_branch == Some(true));
        if reconcile_write && !force {
            return Err(ProjectError::new(
                "worktree_cleanup_reconciliation_required",
                "The worktree has an unresolved isolated write and was kept. After explicit user confirmation to discard it, retry matter_cancel with a new operation_id, cleanup_worktree: true (cleanupWorktree: true in the native tool), and force: true.",
            ));
        }
        let already_cleaned = plan["worktreeCleanup"]["status"] == "cleaned";
        let previous = &plan["worktreeCleanup"];
        if already_cleaned
            && (matter
                .as_ref()
                .is_none_or(|target| target.retire_branch.is_none())
                || previous["branchDeleted"] == true
                || previous["branchReason"] == "branch_already_absent"
                || previous["branchReason"] == "not_managed_branch"
                || previous["branchReason"] == "branch_has_commits"
                    && matter
                        .as_ref()
                        .is_some_and(|target| target.retire_branch == Some(false)))
        {
            let mut receipt = previous.clone();
            if receipt["branchDeleted"] == true {
                receipt["branchDeleted"] = json!(false);
                receipt["branchReason"] = json!("branch_already_absent");
            }
            receipt["alreadyCleaned"] = json!(true);
            return Ok(Some(receipt));
        }
        let cancelling_for_write_recovery = reconcile_write
            && (plan["status"] == "interrupted"
                || (plan["status"] == "paused" && plan["delegationOrigin"]["phase"] == "blocked"));
        if !(session_execution_ended(&plan) || cancelling_for_write_recovery)
            || !discard
                && !plan["deliveryReview"].is_object()
                && plan["deliveryHandoff"]["status"] != "delivered"
        {
            return Err(ProjectError::code("worktree_cleanup_not_admitted"));
        }
        let binding = &plan["deliveryBinding"];
        let tree = cleanup_tree(binding, retiring_branch);
        let Some(handle) = self.worktree_handle_at(&plan, tree, matter.is_none())? else {
            return Ok(None);
        };
        if force
            && ((binding["worktreePath"].is_string()
                && binding["executionRoot"] != binding["worktreePath"])
                || binding["repoRoot"] != binding["targetWorkspacePath"]
                || binding["taskBranch"] != binding["branch"]
                || binding["baseSha"] != binding["baselineCommit"])
        {
            return Err(ProjectError::code("UNSAFE_WORKTREE_PATH"));
        }
        let common = GoalWorktreeAdapter::canonical_common(&handle)?;
        let _common = self.worktrees.common_lock(&common)?;
        if self.other_pending_operation(&plan, &common) {
            return Err(ProjectError::code("worktree_resource_busy"));
        }
        if reconcile_write {
            let origin = &plan["delegationOrigin"];
            if binding["executionRoot"] != *tree
                || plan["targetWorkspacePath"] != *tree
                || binding["effectiveIsolation"] != "worktree"
                || binding["executionIsolation"] != "worktree"
                || !binding["repoKey"].is_string()
                || binding["repoCommonDir"] != json!(common)
                || binding["isolationDiagnostic"].is_object()
                || origin["takeover"].is_object()
                || self
                    .verifying_sessions
                    .lock()
                    .map_or(true, |active| active.contains_key(session_id))
            {
                return Err(ProjectError::code(
                    "worktree_cleanup_reconciliation_required",
                ));
            }
        }
        let cleanup = if let Some(target) = matter {
            let plan_id = plan["planId"]
                .as_str()
                .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?;
            // Old receipts omitted the removed checkout's HEAD. The frozen base
            // can authorize retirement of a zero-commit branch only.
            let previous_tip = if already_cleaned {
                let tip = &previous["taskHead"];
                Some(if tip.is_null() {
                    handle.baseline_commit.as_str()
                } else {
                    tip.as_str().ok_or_else(|| {
                        ProjectError::code("worktree_cleanup_reconciliation_required")
                    })?
                })
            } else {
                None
            };
            self.worktrees.plan_matter_cleanup(
                &handle,
                plan_id,
                target.retire_branch,
                plan["legacyDirectoryIdentity"]
                    .as_str()
                    .or(target.directory_identity),
                previous_tip,
                None,
            )?
        } else {
            self.worktrees
                .plan_cleanup(&handle, discard)?
                .ok_or_else(|| ProjectError::code("worktree_cleanup_dirty"))?
        };
        if force {
            self.check_force_cleanup_target(&handle)?;
        }
        if reconcile_write {
            let blocker = peer_store::ExecutionResourceStore::open_or_initialize(&self.data_home)
                .and_then(|store| {
                    store.inspect_worktree_cleanup(
                        &handle.worktree_path,
                        &handle.repository_root,
                        &common,
                    )
                })
                .map_err(|error| ProjectError::code(error.code()))?;
            if blocker.is_some() {
                return Err(ProjectError::code("worktree_resource_busy"));
            }
        }
        let changed_files = if already_cleaned {
            serde_json::from_value(previous["changedFiles"].clone()).unwrap_or_default()
        } else {
            self.worktrees.changed_files(&handle)
        };
        // A missing checkout has no directory identity to reserve. Its
        // remaining operation changes Git metadata under the common-dir Claim.
        let claim_path = if handle.worktree_path.is_dir() {
            &handle.worktree_path
        } else {
            &common
        };
        self.begin_worktree_operation(
            &mut plan,
            common.clone(),
            WorktreeAction::Cleanup {
                cleanup,
                changed_files,
            },
        )?;
        if !self.reserve_worktree_operation(&plan, &[claim_path])? {
            self.finish_worktree_operation(
                &mut plan,
                &json!({
                    "status":"stopped", "reason":"worktree_resource_busy", "updatedAt":now_iso()
                }),
            )?;
            return Err(ProjectError::code("worktree_resource_busy"));
        }
        if reconcile_write {
            plan["worktreeWriteRecovery"] = json!({
                "resolvedAt": now_iso(),
                "disposition": "discard",
                "priorBlockedReason": plan["runner"]["blockedReason"],
                "priorWorkerConversationId": plan["delegationOrigin"]["workerConversationId"],
                "priorExecutionGeneration": plan["delegationOrigin"]["executionGeneration"],
            });
            plan["runner"]["blockedReason"] = Value::Null;
            if cancelling_for_write_recovery {
                plan["status"] = json!("cancelled");
                plan["delegationOrigin"]["phase"] = json!("cancelled");
                plan["runner"]["status"] = json!("cancelled");
            }
        }
        self.allow_worktree_dispatch(&mut plan)?;
        self.reconcile_cleanup(&mut plan, &handle)?;
        Ok(Some(plan["worktreeCleanup"].clone()))
    }

    fn check_force_cleanup_target(&self, handle: &WorktreeHandle) -> Result<(), ProjectError> {
        if self.worktrees.target_has_unfinished_git_operation(handle)? {
            return Err(ProjectError::new(
                "worktree_cleanup_reconciliation_required",
                "Reconcile the unfinished Git operation in the target checkout before retrying cleanup.",
            ));
        }
        Ok(())
    }

    fn reconcile_cleanup(
        &self,
        plan: &mut Value,
        handle: &WorktreeHandle,
    ) -> Result<bool, ProjectError> {
        let operation: WorktreeOperation =
            serde_json::from_value(plan["worktreeOperation"].clone())
                .map_err(|_| ProjectError::code("worktree_cleanup_reconciliation_required"))?;
        let WorktreeAction::Cleanup {
            cleanup,
            changed_files,
        } = operation.action
        else {
            return Err(ProjectError::code(
                "worktree_cleanup_reconciliation_required",
            ));
        };
        if cleanup.force_target.is_some() {
            self.check_force_cleanup_target(handle)?;
        }
        self.recheck_legacy_cleanup(plan)?;
        let residue = plan["worktreeOperation"]["ownerResidue"] == true
            && plan["worktreeOperation"]["ownerAuditRef"]
                .as_str()
                .is_some_and(|a| a.starts_with("owner_manual_attestation:"));
        let result = if residue {
            self.worktrees.remove_owner_residue(handle, &cleanup)
        } else {
            self.worktrees.cleanup(handle, &cleanup)
        };
        if result != Ok(true) {
            // A completed Git command that left the very same registered
            // checkout intact can be retried only by a fresh owner decision.
            if plan["worktreeOperation"]["ownerAuditRef"].is_string()
                && (residue
                    || worktree::verify_binding(&plan["deliveryBinding"])
                        && handle.worktree_path.is_dir())
            {
                let code = result
                    .err()
                    .map_or("worktree_cleanup_reconciliation_required", |e| e.code);
                let failure = json!({"status":"blocked","reason":code,"updatedAt":now_iso()});
                plan["worktreeCleanup"] = failure.clone();
                self.finish_worktree_operation(plan, &failure)?;
                return Err(ProjectError::code(code));
            }
            plan["worktreeCleanup"] = json!({"status":"reconciling", "reason":"worktree_cleanup_reconciliation_required", "updatedAt":now_iso()});
            self.persist_worktree_state(plan, None)?;
            self.protect_worktree_operation(plan)?;
            return Err(ProjectError::code(
                "worktree_cleanup_reconciliation_required",
            ));
        }
        let auto_gc = operation.operation_id.starts_with("auto-gc-");
        let mut receipt = json!({
            "status":"cleaned", "discarded":cleanup.discard, "taskHead":cleanup.task_head,
            "changedFiles":changed_files, "updatedAt":now_iso(),
        });
        if auto_gc {
            receipt["reason"] = json!("auto_gc");
        }
        if cleanup.force_target.is_some() {
            receipt["forced"] = json!(true);
        }
        let retain_branch = (operation.operation_id.starts_with("workbench-") || auto_gc)
            && (cleanup.matter_target.is_none() || cleanup.task_head != handle.baseline_commit);
        if retain_branch {
            receipt["branchReason"] = json!(if cleanup.task_head != handle.baseline_commit {
                "branch_has_commits"
            } else {
                "branch_retained"
            });
        }
        if !retain_branch && let Some(target) = &cleanup.matter_target {
            let reason = match self.worktrees.cleanup_matter_branch(
                handle,
                &plan["deliveryBinding"],
                &cleanup,
                &target.plan_id,
            ) {
                Ok(reason) => reason,
                Err(_) => Some("branch_delete_failed"),
            };
            if reason != Some("not_managed_branch") {
                receipt["branch"] = json!(handle.branch);
            }
            receipt["branchDeleted"] = json!(reason.is_none());
            if let Some(reason) = reason {
                receipt["branchReason"] = json!(reason);
            }
        }
        if cleanup.allow_ignored && plan["externalClosure"].is_object() {
            plan["deliveryHandoff"] = std::mem::take(&mut plan["externalClosure"]);
            plan["deliveryHandoff"]["worktreeCleaned"] = json!(true);
        }
        plan["worktreeCleanup"] = receipt.clone();
        self.finish_worktree_operation(plan, &receipt)?;
        Ok(true)
    }

    pub(super) fn recover_worktree_lifecycle(
        &self,
        workspace_id: &str,
        plan: &mut Value,
    ) -> Result<bool, ProjectError> {
        self.load_worktree_state(plan)?;
        if self.authorize_plan(plan).is_err() {
            return Ok(true);
        }
        if !plan["worktreeOperation"].is_null() {
            let operation: WorktreeOperation =
                match serde_json::from_value(plan["worktreeOperation"].clone()) {
                    Ok(operation) => operation,
                    Err(_) => return Ok(true),
                };
            if operation.binding_identity != sha256_json(&plan["deliveryBinding"])
                || operation.generation != operation_generation(plan)
                || (operation.dispatch_allowed && self.paused_or_unknown_write(plan)?)
            {
                return Ok(true);
            }
            let matter_cleanup = matches!(&operation.action,
                WorktreeAction::Cleanup { cleanup, .. } if cleanup.matter_target.is_some()
            );
            let tree = cleanup_tree(&plan["deliveryBinding"], matter_cleanup);
            let Ok(Some(handle)) = self.worktree_handle_at(plan, tree, false) else {
                return Ok(true);
            };
            if GoalWorktreeAdapter::canonical_common(&handle).as_ref()
                != Ok(&operation.repo_common_dir)
            {
                return Ok(true);
            }
            let Ok(_common) = self.worktrees.common_lock(&operation.repo_common_dir) else {
                return Ok(true);
            };
            if let Some(receipt) = operation.verified_receipt.clone() {
                self.finish_worktree_operation(plan, &receipt)?;
                return Ok(true);
            }
            if !operation.dispatch_allowed {
                self.finish_worktree_operation(plan, &json!({
                    "status":"stopped", "reason":"worktree_operation_not_dispatched", "updatedAt":now_iso(),
                }))?;
                return Ok(true);
            }
            match operation.action {
                WorktreeAction::BaseMerge {
                    merge,
                    branch,
                    path,
                } => {
                    let tip = worktree::base_tip(&handle.repository_root, &branch);
                    if !path.try_exists().unwrap_or(true)
                        && tip.as_deref().is_some_and(|tip| {
                            worktree::verified_merge_tip(&handle.repository_root, tip, &merge)
                        })
                    {
                        let receipt = Self::base_receipt(
                            plan,
                            &branch,
                            &merge,
                            &HandoffOutcome::Merged {
                                commit_sha: tip.unwrap(),
                            },
                        );
                        plan["deliveryHandoff"] = receipt.clone();
                        self.finish_worktree_operation(plan, &receipt)?;
                    } else {
                        self.protect_worktree_operation(plan)?;
                    }
                }
                WorktreeAction::Publish { .. } => {
                    // A local tracking ref cannot prove a remote write. Never retry on recovery.
                    self.protect_worktree_operation(plan)?;
                }
                WorktreeAction::Handoff { merge } => {
                    let outcome = if worktree::verify_binding(&plan["deliveryBinding"])
                        && let Ok(Some(commit_sha)) = self.worktrees.observed_merge(&handle, &merge)
                    {
                        HandoffOutcome::Merged { commit_sha }
                    } else if operation.merge_process_stopped
                        && self.worktrees.verify_target_tip(&handle, &merge.before) == Ok(None)
                    {
                        stop(
                            "merge_rolled_back",
                            "The host verified that the target checkout was restored.",
                        )
                    } else {
                        stop(
                            "handoff_reconciliation_required",
                            "The interrupted merge requires review of the target checkout.",
                        )
                    };
                    let receipt = Self::merge_receipt(plan, &outcome);
                    if receipt["status"] != "reconciling" {
                        plan["deliveryHandoff"] = receipt.clone();
                        self.finish_worktree_operation(plan, &receipt)?;
                    } else {
                        if plan["deliveryHandoff"]["status"] != "reconciling" {
                            plan["deliveryHandoff"] = receipt;
                            self.persist_worktree_state(plan, None)?;
                        }
                        self.protect_worktree_operation(plan)?;
                    }
                }
                WorktreeAction::Cleanup { .. } => {
                    // A still-present checkout may have changed after the
                    // original owner decision. Never repeat destructive work.
                    if plan["worktreeOperation"]["ownerAuditRef"].is_string()
                        && handle.worktree_path.try_exists().unwrap_or(true)
                    {
                        let result = json!({"status":"blocked","reason":"owner_confirmation_required","updatedAt":now_iso()});
                        plan["worktreeCleanup"] = result.clone();
                        self.finish_worktree_operation(plan, &result)?;
                        return Ok(true);
                    }
                    if (operation.operation_id.starts_with("workbench-")
                        || operation.operation_id.starts_with("auto-gc-")
                        || plan["externalClosure"].is_object())
                        && handle.worktree_path.try_exists().unwrap_or(true)
                    {
                        self.protect_worktree_operation(plan)?;
                        return Ok(true);
                    }
                    if let Err(error) = self.reconcile_cleanup(plan, &handle)
                        && error.code != "worktree_cleanup_reconciliation_required"
                    {
                        return Err(error);
                    }
                }
            }
            return Ok(true);
        }

        let binding = &plan["deliveryBinding"];
        if binding["isolationDiagnostic"]["reasonCode"] == "preparation_pending"
            && let (Some(path), Some(id)) = (
                plan["originWorkspacePath"].as_str(),
                plan["planId"].as_str(),
            )
        {
            let path = Path::new(path);
            let mut binding = binding.clone();
            if self.workspace_binding_current(workspace_id, path)
                && worktree::verify_target(&self.data_home, path, &binding)
            {
                self.worktrees.prepare_bound(id, &mut binding, true);
            } else {
                worktree::block_binding(&mut binding, "verify", "target_not_authorized");
            }
            plan["deliveryBinding"] = binding;
            self.publish_isolation_result(plan)?;
            self.finish_parent_dispatch(plan)?;
            return Ok(true);
        }

        if binding["requestedIsolation"].is_string()
            && plan["delegationOrigin"]["readOnly"] != true
            && plan["delegationOrigin"]["phase"] == "running"
            && plan["status"] == "executing"
            && plan["delegationOrigin"]["coordinationBinding"].is_null()
        {
            let verified = self.check_execution_isolation(plan);
            if verified.is_err() {
                return Ok(true);
            }
            let tree = self.worktree_handle_from_plan(plan, true)?;
            let worker_started = plan["delegationOrigin"]["workerConversationId"].is_string();
            let stopped = !worker_started || self.load_worker_checkpoint(plan)?.is_some();
            let dirty_or_unknown =
                tree.is_some_and(|handle| self.worktrees.worktree_is_clean(&handle) != Ok(true));
            if !stopped || dirty_or_unknown || self.paused_or_unknown_write(plan)? {
                plan["status"] = json!("paused");
                plan["delegationOrigin"]["phase"] = json!("blocked");
                plan["runner"]["status"] = json!("blocked");
                plan["runner"]["blockedReason"] = json!(WORKTREE_WRITE_RECONCILIATION);
                plan["updatedAt"] = json!(now_iso());
                self.persist_worktree_state(plan, None)?;
                return Ok(true);
            }
            if worker_started {
                plan["status"] = json!("accepted");
                plan["delegationOrigin"]["phase"] = json!("queued");
                plan["delegationOrigin"]["continueWorkerConversation"] = json!(true);
                plan["updatedAt"] = json!(now_iso());
                self.persist_worktree_state(plan, None)?;
                return Ok(true);
            }
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests;

impl SessionSupervisor {
    pub(super) fn fence_closure_lock(
        &self,
        plan: &Value,
    ) -> Result<Option<std::fs::File>, ProjectError> {
        if self.has_unsettled_conversation_write(plan)?
            || !plan["worktreeOperation"].is_null()
            || self.verifying_sessions.lock().map_or(true, |v| {
                v.contains_key(
                    plan["delegationOrigin"]["sessionId"]
                        .as_str()
                        .unwrap_or_default(),
                )
            })
        {
            return Err(ProjectError::code("OUTCOME_UNKNOWN"));
        }
        if plan["deliveryBinding"]["worktreePath"].is_null()
            && self.index_binding(plan)?.is_none()
            && !self.has_live_episode(plan)
        {
            return Ok(None);
        }
        let Some(handle) = self.worktree_handle_from_plan(plan, true)? else {
            return Err(ProjectError::code("OUTCOME_UNKNOWN"));
        };
        let common = GoalWorktreeAdapter::canonical_common(&handle)?;
        let guard = self.worktrees.common_lock(&common)?;
        let git = worktree::workbench::git_snapshot(&self.worktrees, plan, &handle)?;
        if git["ignoredFilesCount"] != 0 {
            return Err(ProjectError::code("ignored_files"));
        }
        let blocked = peer_store::ExecutionResourceStore::open_or_initialize(&self.data_home)
            .and_then(|store| {
                store.inspect_worktree_cleanup(
                    &handle.worktree_path,
                    &handle.repository_root,
                    &common,
                )
            })
            .map_err(|_| ProjectError::code("OUTCOME_UNKNOWN"))?;
        if blocked.is_some() || self.other_pending_operation(plan, &common) {
            return Err(ProjectError::code("OUTCOME_UNKNOWN"));
        }
        Ok(Some(guard))
    }
    #[cfg(test)]
    fn cleanup_snapshot(&self, plan: &Value) -> Result<Value, ProjectError> {
        self.snapshot_for_policy(plan, peer_protocol::orchestration::SAFE, true)
    }
    fn snapshot_for_policy(
        &self,
        plan: &Value,
        policy: &str,
        inspect_claims: bool,
    ) -> Result<Value, ProjectError> {
        let mut reasons = Vec::new();
        if !session_execution_ended(plan)
            || self.has_live_host_execution(plan)
            || self.paused_or_unknown_write(plan)?
        {
            reasons.push("active_or_unknown");
        }
        if !plan["worktreeOperation"].is_null() {
            reasons.push("pending_operation");
        }
        if let Err(e) = self.authorize_plan(plan) {
            if e.code != "WORKTREE_FENCED" {
                return Err(e);
            }
            reasons.push("WORKTREE_FENCED");
        }
        let git = match self.worktree_handle_from_plan(plan, true).and_then(|h| {
            let handle = h.ok_or_else(|| ProjectError::code("worktree_identity_mismatch"))?;
            if inspect_claims {
                let common = GoalWorktreeAdapter::canonical_common(&handle)?;
                let busy = peer_store::ExecutionResourceStore::open_or_initialize(&self.data_home)
                    .and_then(|s| {
                        s.inspect_worktree_cleanup(
                            &handle.worktree_path,
                            &handle.repository_root,
                            &common,
                        )
                    })
                    .map_err(|_| ProjectError::code("OUTCOME_UNKNOWN"))?;
                if busy.is_some() || self.other_pending_operation(plan, &common) {
                    reasons.push("worktree_resource_busy");
                }
            }
            worktree::workbench::git_snapshot(&self.worktrees, plan, &handle)
        }) {
            Ok(git) => git,
            Err(error) => {
                reasons.push(error.code);
                json!({"commit":worktree::workbench::observed_head(&self.data_home,self,plan)})
            }
        };
        if git["dirty"]["modifiedCount"].as_u64().unwrap_or(0) > 0 {
            reasons.push("dirty_tracked");
        }
        if git["dirty"]["untrackedCount"].as_u64().unwrap_or(0) > 0 {
            reasons.push("untracked_files");
        }
        if git["clean"] == false && git["dirty"].is_null() {
            reasons.push("dirty_tracked");
        }
        let delivered = git["commit"].is_string()
            && worktree::workbench::delivered_head(&self.data_home, plan)
                .is_some_and(|sha| git["commit"] == sha);
        let closed_external_landed = worktree::workbench::handoff_closed_external_landed(plan);
        if git["merged"] == false && !delivered {
            reasons.push("unmerged_commits");
        }
        if git["ignoredFilesCount"].as_u64().unwrap_or(0) > 0 {
            let terminal_status = matches!(
                plan["status"].as_str(),
                Some("cancelled" | "failed" | "abandoned")
            ) || matches!(
                derive_session_status(plan).as_str(),
                "accepted" | "cancelled" | "failed" | "superseded"
            ) || plan["resultAcceptance"]["acceptedAt"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
                || plan["deliveryHandoff"]["status"] == "delivered"
                || self
                    .worker_view(plan)
                    .is_ok_and(|w| w["disposition"] == "abandoned");
            let settled = delivered
                || closed_external_landed
                || (git["merged"] == true
                    && (git["branchWillBeRetained"] == true || terminal_status));
            if !settled {
                reasons.push("unsettled_worktree");
            }
            if policy == peer_protocol::orchestration::STRICT {
                reasons.push("ignored_files");
            }
        }
        let decision = if reasons.is_empty() {
            "remove"
        } else {
            "blocked"
        };
        Ok(
            json!({"policy":policy,"decision":decision,"reasons":reasons,"git":git,"binding":sha256_json(&plan["deliveryBinding"]),"generation":operation_generation(plan),"updatedAt":plan["updatedAt"]}),
        )
    }
    pub(crate) fn preview_tree(
        &self,
        ws: &str,
        principal: &str,
        revision: u64,
        tree: &worktree::workbench::Tree,
        policy: &str,
    ) -> Result<Value, ProjectError> {
        let snapshot = self.snapshot_for_policy(&tree.plan, policy, true)?;
        self.cleanup_previews
            .lock()
            .map_err(|_| ProjectError::code("OUTCOME_UNKNOWN"))?
            .issue(ws, principal, revision, tree, snapshot)
    }
    // An interrupted control write is reconciled by the durable Git operation
    // ID only. Never create a new preview or replay an unconfirmed discard.
    pub(crate) fn recover_tree_result(
        &self,
        ws: &str,
        op: &str,
        id: &str,
    ) -> Result<Value, ProjectError> {
        let _lock = self.transition_lock()?;
        for mut plan in self.list_workspace_plans(ws) {
            if plan["worktreeOperation"]["operationId"] == op {
                self.recover_worktree_lifecycle(ws, &mut plan)?;
            }
            if let Some(row) = plan["worktreeOperationHistory"]
                .as_array()
                .and_then(|rows| rows.iter().find(|row| row["operationId"] == op))
            {
                let receipt = &row["receipt"];
                let status = match receipt["status"].as_str() {
                    Some("cleaned") => "removed",
                    Some("stopped" | "blocked") => "blocked",
                    _ => return Err(ProjectError::code("OUTCOME_UNKNOWN")),
                };
                return Ok(
                    json!({"targets":[{"worktreeId":id,"status":status,"branchDeleted":receipt["branchDeleted"]==true,"branchReason":receipt["branchReason"],"reason":receipt["reason"]}]}),
                );
            }
        }
        Err(ProjectError::code("OUTCOME_UNKNOWN"))
    }

    pub(crate) fn clean_tree(
        &self,
        ws: &str,
        principal: &str,
        revision: u64,
        p: &Value,
        op: &str,
    ) -> Result<Value, ProjectError> {
        let conflict = || ProjectError::code("VERSION_CONFLICT");
        let unknown = || ProjectError::code("OUTCOME_UNKNOWN");
        let _transition = self.transition_lock()?;
        let preview = self
            .cleanup_previews
            .lock()
            .map_err(|_| unknown())?
            .get(ws, principal, revision, p)?;
        let mut plan = self
            .list_workspace_plans(ws)
            .into_iter()
            .find(|plan| {
                worktree::workbench::binding_key(plan).is_some()
                    && sha256_json(&plan["deliveryBinding"]) == preview.snapshot["binding"]
            })
            .ok_or_else(conflict)?;
        let current = self.index_binding(&plan)?.ok_or_else(conflict)?;
        if current.id != preview.tree_id || current.version != preview.version {
            return Err(conflict());
        }
        self.load_worktree_state(&mut plan)?;
        self.authorize_plan(&plan)?;
        let policy = preview.snapshot["policy"].as_str().ok_or_else(conflict)?;
        let force = p["force"] == true;
        if force && principal != "owner" {
            return Err(ProjectError::code("PERMISSION_DENIED"));
        }
        if self.snapshot_for_policy(&plan, policy, true)? != preview.snapshot {
            return Err(conflict());
        }
        let explicit_discard = force
            && preview.snapshot["reasons"]
                .as_array()
                .is_some_and(|reasons| {
                    reasons
                        .iter()
                        .all(|r| r == "dirty_tracked" || r == "untracked_files")
                });
        if preview.snapshot["decision"] == "blocked" && !explicit_discard {
            return Ok(
                json!({"status":"blocked","removed":0,"targets":[{"worktreeId":preview.tree_id,"status":"blocked","reasons":preview.snapshot["reasons"]}]}),
            );
        }
        let h = self
            .worktree_handle_from_plan(&plan, true)
            .map_err(|_| conflict())?
            .ok_or_else(conflict)?;
        let common = GoalWorktreeAdapter::canonical_common(&h).map_err(|_| conflict())?;
        let _common = self.worktrees.common_lock(&common)?;
        if self.other_pending_operation(&plan, &common) {
            return Err(conflict());
        }
        let binding = self.index_binding(&plan)?.ok_or_else(conflict)?;
        if binding.id != preview.tree_id
            || binding.version != preview.version
            || self.snapshot_for_policy(&plan, policy, true)? != preview.snapshot
        {
            return Err(conflict());
        }
        let id = plan["planId"].as_str().ok_or_else(conflict)?;
        let ignored = if preview.snapshot["git"]["ignoredFilesCount"] != 0 {
            Some(
                preview.snapshot["git"]["ignoredDigest"]
                    .as_str()
                    .ok_or_else(conflict)?
                    .to_owned(),
            )
        } else {
            None
        };
        let allow_ignored = ignored.is_some();
        let mut cleanup =
            self.worktrees
                .plan_matter_cleanup(&h, id, Some(force), None, None, ignored)?;
        cleanup.allow_ignored = allow_ignored;
        let keep = cleanup.has_task_commits(&h);
        if force {
            // Never invoke orphan-directory removal. Even a user-confirmed
            // discard is confined to a still-registered Git checkout.
            cleanup.matter_target = None;
        }
        let changed_files = self.worktrees.changed_files(&h);
        let operation = WorktreeOperation {
            operation_id: op.into(),
            binding_identity: sha256_json(&plan["deliveryBinding"]),
            repo_common_dir: common.clone(),
            generation: operation_generation(&plan),
            started_at: now_iso(),
            action: WorktreeAction::Cleanup {
                cleanup,
                changed_files,
            },
            dispatch_allowed: false,
            merge_process_stopped: false,
            verified_receipt: None,
        };
        plan["worktreeOperation"] = json!(operation);
        self.persist_worktree_state(&mut plan, None)
            .map_err(|_| unknown())?;
        if !self.reserve_worktree_operation(&plan, &[&h.worktree_path, &common])? {
            self.finish_worktree_operation(
                &mut plan,
                &json!({"status":"blocked","reason":"worktree_resource_busy"}),
            )?;
            return Err(conflict());
        }
        let mut original = plan.clone();
        original["worktreeOperation"] = Value::Null;
        if self.snapshot_for_policy(&original, policy, false)? != preview.snapshot
            || self
                .index_binding(&original)?
                .is_none_or(|b| b.version != preview.version || b.id != preview.tree_id)
            || peer_store::PolicyStore::new(&self.data_home)
                .read_existing(ws)
                .map_or(true, |policy| policy.revision != revision)
        {
            self.finish_worktree_operation(
                &mut plan,
                &json!({"status":"blocked","reason":"VERSION_CONFLICT"}),
            )?;
            return Err(conflict());
        }
        self.allow_worktree_dispatch(&mut plan)
            .map_err(|_| unknown())?;
        self.reconcile_cleanup(&mut plan, &h)
            .map_err(|_| unknown())?;
        Ok(
            json!({"targets":[{"worktreeId":preview.tree_id,"status":"removed","branchDeleted":plan["worktreeCleanup"]["branchDeleted"]==true,"branchReason":if keep{json!("branch_has_commits")}else{plan["worktreeCleanup"]["branchReason"].clone()}}]}),
        )
    }
}

//! Session handoff is an explicit local decision. The plan transition lock spans
//! validation, intent, the existing governed Git lifecycle and receipt commit.
use super::*;
use crate::acceptance::{HandoffAction, HandoffCardRequest, handoff_actions};

impl SessionSupervisor {
    // A repair returns to the task for review. Its receipt outlives the worker,
    // so a later explicit follow-up must not inherit the card's wake policy.
    pub(crate) fn is_handoff_repair_epoch(plan: &Value) -> bool {
        let repair = &plan["handoffRepair"];
        repair["targetTip"].is_string()
            && (repair["followUpEpoch"].is_null() // Legacy repair receipt.
                || repair["followUpEpoch"] == plan["delegationOrigin"]["followUpEpoch"])
    }

    pub(crate) fn act_handoff_card(
        &self,
        request: &HandoffCardRequest,
        owns_lease: impl Fn() -> bool,
    ) -> Result<Value, ProjectError> {
        self.run_handoff_card(request, owns_lease, None)
    }

    pub(crate) fn run_handoff_card(
        &self,
        request: &HandoffCardRequest,
        owns_lease: impl Fn() -> bool,
        control_matter: Option<&str>,
    ) -> Result<Value, ProjectError> {
        let ws = &request.workspace_id;
        let writer = if control_matter.is_some() {
            let hub = self
                .parent_coordination
                .as_ref()
                .ok_or_else(|| ProjectError::code("LEASE_REQUIRED"))?;
            let generation = hub
                .lease_epoch(ws)
                .ok_or_else(|| ProjectError::code("LEASE_REQUIRED"))?;
            Some((hub, generation))
        } else {
            None
        };
        let transition = self.transition_lock()?;
        let sid = &request.session_id;
        let op = request.operation_id.as_str();
        if op.trim().is_empty() || op.len() > 128 || op.chars().any(char::is_control) {
            return Err(ProjectError::code("INVALID_OPERATION_ID"));
        }
        let mut plan = self
            .find_plan_by_session(ws, sid)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        if plan["delegationOrigin"]["workspaceId"] != *ws {
            return Err(ProjectError::code("WORKSPACE_MISMATCH"));
        }
        if control_matter.is_some_and(|id| plan["delegationOrigin"]["matterId"] != id) {
            return Err(ProjectError::code("FORBIDDEN"));
        }
        if !owns_lease()
            || writer.is_some_and(|(hub, generation)| !hub.holds_generation(ws, &generation))
        {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        self.load_worktree_state(&mut plan)?;
        self.authorize_plan(&plan)?;
        let digest = sha256_json(&json!(request));
        let prior = &plan["handoffOperations"][op];
        if !prior.is_null() {
            if prior["digest"] != digest {
                return Err(ProjectError::code("OPERATION_MISMATCH"));
            }
            let mut result = prior["receipt"].clone();
            if !result.is_object() {
                return Err(ProjectError::code("HANDOFF_RECONCILIATION_REQUIRED"));
            }
            result["replayed"] = json!(true);
            return Ok(result);
        }
        let fact = crate::acceptance::build_handoff_fact(&plan, sid)
            .ok_or_else(|| ProjectError::code("STALE_HANDOFF_CARD"))?;
        if fact.deferred
            || request.question_id != fact.question_id
            || request.card_id != format!("card:question:{sid}:{}", fact.question_id)
        {
            return Err(ProjectError::code("STALE_HANDOFF_CARD"));
        }
        // Keep the original merge button safe across a checkout change between
        // rendering and dispatch. These checks can only return a fresh pause.
        let blocked_merge = request.action == HandoffAction::MergeNow
            && fact.handoff["status"] == "stopped"
            && !crate::is_handoff_conflict(&fact.handoff)
            && (fact.handoff["branchMismatch"] == true
                || fact.handoff["stoppedReason"] == "target_workspace_dirty");
        let pending = fact.handoff["status"] != "published_branch";
        let base_request = pending
            && request.action == HandoffAction::MergeToBaseBranch
            && !crate::is_handoff_conflict(&fact.handoff)
            && fact.handoff["status"] != "already_landed";
        let recheck = pending
            && request.action == HandoffAction::RecheckTarget
            && !crate::is_handoff_conflict(&fact.handoff);
        if !(handoff_actions(&fact.handoff).contains(&request.action)
            || blocked_merge
            || base_request
            || recheck)
            || (request.cleanup_worktree.is_some()
                && request.action != HandoffAction::MarkAlreadyLanded)
        {
            return Err(ProjectError::code("HANDOFF_ACTION_NOT_ALLOWED"));
        }
        if request.action == HandoffAction::ResolveConflictInTask
            && let Some((matter_id, _)) = crate::matter::bound_matter_ref(&plan)
        {
            crate::matter::MatterService::new(&self.data_home)
                .require_active_for_handoff_repair(ws, matter_id)?;
        }
        if request.action == HandoffAction::DiscardChanges && !request.confirm_discard {
            return Err(ProjectError::code("DISCARD_CONFIRMATION_REQUIRED"));
        }
        // MergeToBaseBranch targets the bound base branch in an isolated worktree
        // and refreshes its live HEAD under common_lock, so main checkout drift
        // or a preceding parallel merge must not fail with HANDOFF_TARGET_MISMATCH.
        if !recheck
            && request.action != HandoffAction::MergeToBaseBranch
            && (request
                .expected_target_branch
                .as_deref()
                .is_some_and(|b| fact.handoff["targetBranch"] != b)
                || request
                    .expected_target_tip
                    .as_deref()
                    .is_some_and(|t| fact.handoff["targetTip"] != t))
        {
            return Err(ProjectError::code("HANDOFF_TARGET_MISMATCH"));
        }
        if plan["handoffOperations"]
            .as_object()
            .is_some_and(|ops| ops.values().any(|v| v["receipt"].is_null()))
        {
            return Err(ProjectError::code("HANDOFF_RECONCILIATION_REQUIRED"));
        }
        plan["handoffOperations"][op] = json!({
            "cardId":request.card_id,"action":request.action,"digest":digest,"startedAt":now_iso(),
        });
        // Only Git effects need a separate intent. Local decisions commit
        // their state and replay receipt in the same atomic plan replacement.
        if matches!(
            request.action,
            HandoffAction::MergeNow | HandoffAction::DiscardChanges | HandoffAction::RecheckTarget
        ) {
            self.persist_worktree_state(&mut plan, Some(op))?;
        }
        // New actions persist their identity atomically with the worktree
        // intent or the local decision. A crash before admission has no effects.
        let mut receipt = match self.execute_card_action(
            request,
            &mut plan,
            fact.handoff,
            control_matter.is_some(),
        ) {
            Ok(result) => result,
            Err(err) if err.code == "MATTER_NOT_ACTIVE" => return Err(err),
            Err(err) => {
                let mut failed = json!({
                    "ok": false,
                    "handled": true,
                    "status": "failed",
                    "reason": err.code,
                });
                if !err.detail.is_empty() && err.detail != err.code {
                    failed["detail"] = json!(err.detail);
                }
                for key in [
                    "conflictFiles",
                    "conflictFilesTotal",
                    "conflictFilesTruncated",
                ] {
                    if let Some(value) = plan["deliveryHandoff"].get(key)
                        && !value.is_null()
                    {
                        failed[key] = value.clone();
                    }
                }
                failed
            }
        };
        receipt["operationId"] = json!(op);
        if receipt["status"] == "failed" {
            let intent = plan["handoffOperations"][op].clone();
            plan = self.read_plan(
                plan["planId"]
                    .as_str()
                    .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?,
            )?;
            self.load_worktree_state(&mut plan)?;
            plan["handoffOperations"][op] = intent;
        }
        plan["handoffOperations"][op]["receipt"] = receipt.clone();
        self.persist_worktree_state(&mut plan, Some(op))?;
        drop(transition);
        if receipt["status"] == "repairing" {
            let outcome = self.promote_queued(ws, true)?;
            let promoted = outcome.start.iter().any(|started| started == sid)
                || self
                    .find_plan_by_session(ws, sid)
                    .is_some_and(|current| current["delegationOrigin"]["phase"] == "running");
            receipt["promoted"] = json!(promoted);
        }
        Ok(receipt)
    }

    fn execute_card_action(
        &self,
        request: &HandoffCardRequest,
        plan: &mut Value,
        snapshot: Value,
        isolated_only: bool,
    ) -> Result<Value, ProjectError> {
        use HandoffAction::*;
        let ws = &request.workspace_id;
        let sid = &request.session_id;
        let at = now_iso();
        let status = match request.action {
            MarkAlreadyLanded => return self.close_external(plan, request, snapshot),
            PublishBranchForPr => return self.deliver_branch(plan, &snapshot, true),
            MergeToBaseBranch
                if isolated_only
                    || snapshot["branchMismatch"] == true
                    || !snapshot["expectedBaseBranch"].is_string() =>
            {
                return self.deliver_branch(plan, &snapshot, false);
            }
            MergeNow | MergeToBaseBranch | RecheckTarget => {
                let recheck = request.action == RecheckTarget;
                if snapshot["status"] == "already_landed" || snapshot["branchMismatch"] == true {
                    let mut receipt = snapshot;
                    if !recheck
                        && receipt["branchMismatch"] == true
                        && !crate::is_handoff_conflict(&receipt)
                    {
                        receipt["reason"] = json!("target_branch_mismatch");
                        receipt["stoppedReason"] = receipt["reason"].clone();
                    }
                    receipt["updatedAt"] = json!(at);
                    plan["deliveryHandoff"] = receipt.clone();
                    plan["updatedAt"] = json!(at);
                    plan["delegationOrigin"]["handoffAuthorizedAt"] = Value::Null;
                    plan["delegationOrigin"]["handoffAuthorizedTargetTip"] = Value::Null;
                    return Ok(super::delivery::result(&receipt));
                }
                let tip = plan["deliveryBinding"]["expectedTargetTip"].clone();
                let origin = &mut plan["delegationOrigin"];
                origin["handoffAuthorizedAt"] = if recheck { Value::Null } else { json!(at) };
                origin["handoffDeferredAt"] = Value::Null;
                origin["handoffAuthorizedTargetTip"] = if recheck { Value::Null } else { tip };
                let prior = plan["deliveryHandoff"].clone();
                self.persist_worktree_state(plan, Some(&request.operation_id))?;
                let outcome = self.handoff_locked(ws, sid, recheck)?;
                *plan = self.read_plan(
                    plan["planId"]
                        .as_str()
                        .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?,
                )?;
                self.load_worktree_state(plan)?;
                // Early safety stops precede the Git operation and need a fresh card too.
                let mut handoff = if plan["deliveryHandoff"] != prior {
                    plan["deliveryHandoff"].clone()
                } else {
                    let receipt = Self::merge_receipt(plan, &outcome);
                    if receipt["status"] != "reconciling" {
                        plan["deliveryHandoff"] = receipt.clone();
                        plan["updatedAt"] = receipt["updatedAt"].clone();
                    }
                    receipt
                };
                if handoff["status"] == "stopped" {
                    worktree::diagnose(&plan["deliveryBinding"], &mut handoff);
                    if !recheck
                        && handoff["branchMismatch"] == true
                        && handoff["status"] == "stopped"
                        && !crate::is_handoff_conflict(&handoff)
                    {
                        handoff["reason"] = json!("target_branch_mismatch");
                        handoff["stoppedReason"] = handoff["reason"].clone();
                    }
                    plan["deliveryHandoff"] = handoff.clone();
                }
                let ready = handoff["reason"] == "handoff_confirmation_required";
                let mut result = handoff.clone();
                if ready {
                    result["status"] = json!("ready");
                }
                result["ok"] = json!(
                    ready || !matches!(handoff["status"].as_str(), Some("stopped" | "reconciling"))
                );
                result["handled"] = json!(true);
                result["handoff"] = handoff;
                return Ok(result);
            }
            Defer | HandleManually => {
                plan["delegationOrigin"]["handoffDeferredAt"] =
                    plan["deliveryHandoff"]["updatedAt"]
                        .as_str()
                        .map_or_else(|| json!(at), |v| json!(v));
                "deferred"
            }
            DiscardChanges => {
                if self.cleanup_locked(ws, sid, true, None)?.is_none() {
                    return Err(ProjectError::code("cleanup_failed"));
                }
                *plan = self.read_plan(
                    plan["planId"]
                        .as_str()
                        .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?,
                )?;
                self.load_worktree_state(plan)?;
                plan["status"] = json!("cancelled");
                plan["delegationOrigin"]["phase"] = json!("cancelled");
                "discarded"
            }
            ResolveConflictInTask => {
                self.prepare_handoff_repair(plan, &at)?;
                "repairing"
            }
        };
        plan["updatedAt"] = json!(at);
        Ok(
            json!({"ok":true,"handled":true,"status":status,"targetBranch":plan["deliveryBinding"]["targetBranch"],"targetTip":plan["deliveryBinding"]["expectedTargetTip"]}),
        )
    }

    fn prepare_handoff_repair(&self, plan: &mut Value, at: &str) -> Result<(), ProjectError> {
        let handle = self
            .worktree_handle_from_plan(plan, true)?
            .ok_or_else(|| ProjectError::code("worktree_identity_mismatch"))?;
        let common = GoalWorktreeAdapter::canonical_common(&handle)?;
        let _common = self.worktrees.common_lock(&common)?;
        if self.other_pending_operation(plan, &common) || self.paused_or_unknown_write(plan)? {
            return Err(ProjectError::code("worktree_resource_busy"));
        }
        let isolated = plan["deliveryHandoff"]["deliveryMode"] == "isolated_base_worktree";
        let (branch, repair_tip, expected) = if isolated {
            let branch = plan["deliveryHandoff"]["targetBranch"]
                .as_str()
                .ok_or_else(|| ProjectError::code("base_branch_missing"))?;
            (
                branch,
                worktree::base_tip(&handle.repository_root, branch)
                    .ok_or_else(|| ProjectError::code("base_branch_missing"))?,
                &plan["deliveryHandoff"]["targetTip"],
            )
        } else {
            (
                handle.target_branch.as_str(),
                self.worktrees.target_tip_for_repair(&handle)?,
                &plan["deliveryBinding"]["expectedTargetTip"],
            )
        };
        if expected.as_str() != Some(&repair_tip) {
            return Err(ProjectError::code("target_tip_changed"));
        }
        let instruction = format!(
            "用户要求解决合回问题。基于目标分支 {}（提交 {repair_tip}）解决冲突，只修改自己的托管工作树，提交并重新验证，再交回结果。禁止修改主仓或推送远端。",
            branch
        );
        let origin = &plan["delegationOrigin"];
        let prior = origin["followUpEpoch"].as_u64().unwrap_or(0);
        let epoch = prior
            .checked_add(1)
            .filter(|value| *value <= 9_007_199_254_740_991)
            .ok_or_else(|| ProjectError::code("session_message_limit"))?;
        let mut tasks = plan["tasks"].as_array().cloned().unwrap_or_default();
        tasks.push(json!({
            "taskId": format!("repair-{}", uuid::Uuid::new_v4()),
            "title": instruction,
            "status": "pending",
        }));
        plan["status"] = json!("executing");
        plan["resultAcceptance"] = Value::Null;
        plan["qualityReview"] = Value::Null;
        plan["handoffRepair"] = json!({
            "requestedAt":at, "priorHandoff":std::mem::take(&mut plan["deliveryHandoff"]),
            "targetTip": repair_tip, "followUpEpoch": epoch,
        });
        for key in [
            "deliveryReview",
            "verificationReport",
            "criterionResults",
            "modelReviews",
        ] {
            plan[key] = Value::Null;
        }
        if let Some(obj) = plan.as_object_mut() {
            obj.remove("matterResultGit");
        }
        plan["tasks"] = Value::Array(tasks);
        plan["delegationOrigin"]["phase"] = json!("queued");
        // This action authorizes work on the task branch. The next
        // reviewed result has its own handoff card and authorization.
        plan["delegationOrigin"]["handoffAuthorizedAt"] = Value::Null;
        plan["delegationOrigin"]["handoffAuthorizedTargetTip"] = Value::Null;
        plan["delegationOrigin"]["independentVerifier"] = Value::Null;
        plan["delegationOrigin"]["followUpEpoch"] = json!(epoch);
        plan["delegationOrigin"]["initialAttemptId"] = json!(uuid::Uuid::new_v4().to_string());
        plan["delegationOrigin"]["executionGeneration"] = json!(uuid::Uuid::new_v4().to_string());
        plan["delegationOrigin"]["continueWorkerConversation"] = Value::Null;
        plan["delegationOrigin"]["followUpPrompt"] = json!(instruction);
        plan["delegationOrigin"]["pendingSteerEpoch"] = Value::Null;
        plan["delegationOrigin"]["pendingSteerSeq"] = Value::Null;
        plan["delegationOrigin"]["workerTurnsUsed"] = json!(0);
        plan["delegationOrigin"]["handoffDeferredAt"] = Value::Null;
        plan["runner"] = json!({
            "enabled": true,
            "status": "running",
            "phase": "orient",
            "intent": "execute",
            "turnCount": 0,
        });
        plan["updatedAt"] = json!(at);
        if let Some((matter_id, brief_revision)) = crate::matter::bound_matter_ref(plan) {
            let matter_id = matter_id.to_owned();
            if plan["delegationOrigin"]["matterExecutionMode"]
                .as_str()
                .is_none()
            {
                plan["delegationOrigin"]["matterExecutionMode"] = json!("write");
            }
            let ws = plan["delegationOrigin"]["workspaceId"]
                .as_str()
                .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?
                .to_owned();
            let sid = plan["delegationOrigin"]["sessionId"]
                .as_str()
                .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?
                .to_owned();
            let summary = self.summarize(plan);
            crate::matter::MatterService::new(&self.data_home)
                .register_handoff_repair_epoch(
                    &ws,
                    &matter_id,
                    &sid,
                    prior,
                    epoch,
                    brief_revision,
                    plan,
                    &summary,
                )
                .map_err(|err| err.project_error())?;
        }

        Ok(())
    }

    /// Safely converge legacy orphaned `handoffRepair` plans that were left in
    /// `executing`/`queued` (or `stopping` after a pre-fix failed `worker_stop`)
    /// without a registered Matter run epoch, live episode, or SQLite fence.
    /// Preserves the Matter record and worktree untouched.
    pub(crate) fn heal_orphaned_handoff_repair_locked(
        &self,
        workspace_id: &str,
        plan: &mut Value,
    ) -> Result<bool, ProjectError> {
        let Some((matter_id, _)) = crate::matter::bound_matter_ref(plan) else {
            return Ok(false);
        };
        if !Self::is_handoff_repair_epoch(plan) {
            return Ok(false);
        }
        let origin = &plan["delegationOrigin"];
        let Some(session_id) = origin["sessionId"].as_str().filter(|s| !s.is_empty()) else {
            return Ok(false);
        };
        if origin["workspaceId"].as_str() != Some(workspace_id)
            || origin["phase"].as_str() != Some("queued")
            || matches!(
                plan["status"].as_str(),
                Some("completed" | "failed" | "cancelled")
            )
            || origin["runtimeOutcome"] == "unknown"
            || origin["workerTurnsUsed"].as_u64().unwrap_or(0) > 0
            || plan["runner"]["turnCount"].as_u64().unwrap_or(0) > 0
            || !plan["worktreeOperation"].is_null()
            || crate::session_projection::frozen_runtime_identity(plan).is_some()
            || self.has_live_episode(plan)
        {
            return Ok(false);
        }
        let epoch = origin["followUpEpoch"].as_u64().unwrap_or_default();
        let orphaned = peer_store::matter::MatterStore::new(&self.data_home)
            .read(workspace_id, |read| {
                let Some(read) = read else {
                    return Ok(false);
                };
                if crate::orchestration::workbench::check_plan(read, matter_id, plan).is_err() {
                    return Ok(false);
                }
                match read.run(matter_id, session_id, epoch) {
                    Ok(_) => Ok(false),
                    Err(peer_store::matter::MatterStoreError::NotFound) => Ok(true),
                    Err(error) => Err(error),
                }
            })
            .unwrap_or(false);
        if !orphaned {
            return Ok(false);
        }
        let at = now_iso();
        plan["status"] = json!("cancelled");
        plan["delegationOrigin"]["phase"] = json!("cancelled");
        plan["delegationOrigin"]["runtimeOutcome"] = json!("cancelled");
        if !plan["delegationOrigin"]["cancellation"].is_object() {
            plan["delegationOrigin"]["cancellation"] = json!({});
        }
        plan["delegationOrigin"]["cancellation"]["phase"] = json!("completed");
        plan["delegationOrigin"]["cancellation"]["completedAt"] = json!(&at);
        if plan["delegationOrigin"]["cancellation"]["reason"].is_null() {
            plan["delegationOrigin"]["cancellation"]["reason"] =
                json!("orphaned_handoff_repair_reconciled");
        }
        if !plan["runner"].is_object() {
            plan["runner"] = json!({});
        }
        plan["runner"]["enabled"] = json!(false);
        plan["runner"]["status"] = json!("cancelled");
        plan["runner"]["blockedReason"] = Value::Null;
        plan["updatedAt"] = json!(&at);
        self.write_plan(plan)?;
        Ok(true)
    }
}

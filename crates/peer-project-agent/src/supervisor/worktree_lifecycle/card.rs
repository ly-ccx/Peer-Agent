//! Session handoff is an explicit local decision. The plan transition lock spans
//! validation, intent, the existing governed Git lifecycle and receipt commit.
use super::*;
use crate::acceptance::{HandoffAction, HandoffCardRequest, handoff_actions};

impl SessionSupervisor {
    pub(crate) fn act_handoff_card(
        &self,
        request: &HandoffCardRequest,
        owns_lease: impl Fn() -> bool,
    ) -> Result<Value, ProjectError> {
        let transition = self.transition_lock()?;
        let ws = &request.workspace_id;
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
        if !owns_lease() {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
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
        if !handoff_actions(&fact.handoff).contains(&request.action) {
            return Err(ProjectError::code("HANDOFF_ACTION_NOT_ALLOWED"));
        }
        if request.action == HandoffAction::DiscardChanges && !request.confirm_discard {
            return Err(ProjectError::code("DISCARD_CONFIRMATION_REQUIRED"));
        }
        let binding = &plan["deliveryBinding"];
        let tip = binding["expectedTargetTip"]
            .as_str()
            .or_else(|| binding["targetTip"].as_str());
        if request
            .expected_target_branch
            .as_deref()
            .is_some_and(|b| binding["targetBranch"] != b)
            || request
                .expected_target_tip
                .as_deref()
                .is_some_and(|t| Some(t) != tip)
            || fact.handoff["targetBranch"]
                .as_str()
                .is_some_and(|b| binding["targetBranch"] != b)
            || fact.handoff["targetTip"]
                .as_str()
                .is_some_and(|t| Some(t) != tip)
        {
            return Err(ProjectError::code("HANDOFF_TARGET_MISMATCH"));
        }
        if plan["handoffOperations"].as_object().is_some_and(|ops| {
            ops.values()
                .any(|v| v["cardId"] == request.card_id && v["receipt"].is_null())
        }) {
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
            self.write_plan(&plan)?;
        }
        let mut receipt = match self.execute_card_action(request, &mut plan) {
            Ok(result) => result,
            Err(err) => json!({"ok":false,"handled":true,"status":"failed","reason":err.code}),
        };
        receipt["operationId"] = json!(op);
        if receipt["status"] == "failed" {
            let intent = plan["handoffOperations"][op].clone();
            plan = self.read_plan(
                plan["planId"]
                    .as_str()
                    .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?,
            )?;
            plan["handoffOperations"][op] = intent;
        }
        plan["handoffOperations"][op]["receipt"] = receipt.clone();
        self.write_plan(&plan)?;
        drop(transition);
        if receipt["status"] == "repairing" {
            self.promote_queued(ws, true)?;
        }
        Ok(receipt)
    }

    fn execute_card_action(
        &self,
        request: &HandoffCardRequest,
        plan: &mut Value,
    ) -> Result<Value, ProjectError> {
        use HandoffAction::*;
        let ws = &request.workspace_id;
        let sid = &request.session_id;
        let at = now_iso();
        let status = match request.action {
            MergeNow | RecheckTarget => {
                let recheck = request.action == RecheckTarget;
                let tip = plan["deliveryBinding"]["expectedTargetTip"].clone();
                let origin = &mut plan["delegationOrigin"];
                origin["handoffAuthorizedAt"] = if recheck { Value::Null } else { json!(at) };
                origin["handoffDeferredAt"] = Value::Null;
                origin["handoffAuthorizedTargetTip"] = if recheck { Value::Null } else { tip };
                let prior = plan["deliveryHandoff"].clone();
                self.write_plan(plan)?;
                let outcome = self.handoff_locked(ws, sid, recheck)?;
                *plan = self.read_plan(
                    plan["planId"]
                        .as_str()
                        .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?,
                )?;
                // Early safety stops precede the Git operation and need a fresh card too.
                let handoff = if plan["deliveryHandoff"] != prior {
                    plan["deliveryHandoff"].clone()
                } else {
                    let receipt = Self::merge_receipt(plan, &outcome);
                    if receipt["status"] != "reconciling" {
                        plan["deliveryHandoff"] = receipt.clone();
                        plan["updatedAt"] = receipt["updatedAt"].clone();
                    }
                    receipt
                };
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
        let repair_tip = self.worktrees.target_tip_for_repair(&handle)?;
        if plan["deliveryBinding"]["expectedTargetTip"] != repair_tip {
            return Err(ProjectError::code("target_tip_changed"));
        }
        let instruction = format!(
            "用户要求解决合回问题：merge_conflict。基于目标分支 {}（提交 {repair_tip}）解决冲突，只修改自己的托管工作树，提交并重新验证，再交回结果。禁止修改主仓或推送远端。",
            handle.target_branch
        );
        let origin = &plan["delegationOrigin"];
        let epoch = origin["followUpEpoch"]
            .as_u64()
            .unwrap_or(0)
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
            "targetTip": repair_tip,
        });
        for key in [
            "deliveryReview",
            "verificationReport",
            "criterionResults",
            "modelReviews",
        ] {
            plan[key] = Value::Null;
        }
        plan["tasks"] = Value::Array(tasks);
        plan["delegationOrigin"]["phase"] = json!("queued");
        // This action authorizes work on the task branch. The next
        // reviewed result has its own handoff card and authorization.
        plan["delegationOrigin"]["handoffAuthorizedAt"] = Value::Null;
        plan["delegationOrigin"]["handoffAuthorizedTargetTip"] = Value::Null;
        plan["delegationOrigin"]["independentVerifier"] = Value::Null;
        plan["delegationOrigin"]["followUpEpoch"] = json!(epoch);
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

        Ok(())
    }
}

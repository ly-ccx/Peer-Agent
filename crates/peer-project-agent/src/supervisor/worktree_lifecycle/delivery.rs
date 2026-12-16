//! Host-owned effects for explicit handoff decisions. Each write is protected
//! by the same worktree claims and durable dispatch fence as ordinary merges.
use super::*;
use crate::acceptance::{HandoffCardRequest, with_handoff_binding};

pub(super) fn result(receipt: &Value) -> Value {
    let mut value = receipt.clone();
    value["ok"] = json!(!matches!(
        receipt["status"].as_str(),
        Some("stopped" | "failed" | "reconciling")
    ));
    value["handled"] = json!(true);
    value["handoff"] = receipt.clone();
    value
}

impl SessionSupervisor {
    fn delivery_guard(
        &self,
        plan: &Value,
    ) -> Result<(WorktreeHandle, PathBuf, fs::File), ProjectError> {
        if !session_execution_ended(plan) || self.paused_or_unknown_write(plan)? {
            return Err(ProjectError::code("execution_stop_unconfirmed"));
        }
        let handle = self
            .worktree_handle_from_plan(plan, true)?
            .ok_or_else(|| ProjectError::code("worktree_identity_mismatch"))?;
        let common = GoalWorktreeAdapter::canonical_common(&handle)?;
        let lock = self.worktrees.common_lock(&common)?;
        if self.other_pending_operation(plan, &common) {
            return Err(ProjectError::code("worktree_resource_busy"));
        }
        Ok((handle, common, lock))
    }

    pub(super) fn close_external(
        &self,
        plan: &mut Value,
        request: &HandoffCardRequest,
        mut snapshot: Value,
    ) -> Result<Value, ProjectError> {
        let (handle, common, _lock) = self.delivery_guard(plan)?;
        worktree::diagnose(&plan["deliveryBinding"], &mut snapshot);
        let mut receipt = with_handoff_binding(
            json!({"status":"closed_external","worktreeCleaned":false,"updatedAt":now_iso()}),
            &plan["deliveryBinding"],
        );
        let hit = &snapshot["alreadyLandedOn"];
        if hit.is_object() {
            receipt["alreadyLanded"] = json!(true);
            receipt["landedRef"] = hit["ref"].clone();
            receipt["landedCommit"] = hit["commit"].clone();
            receipt["matchKind"] = hit["matchKind"].clone();
        }
        if request.cleanup_worktree == Some(true) {
            let plan_id = plan["planId"]
                .as_str()
                .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?;
            self.worktrees.check_matter_cleanup_path(&handle, plan_id)?;
            if !self.worktrees.worktree_is_clean(&handle)? {
                return Err(ProjectError::code("worktree_has_uncommitted_changes"));
            }
            let cleanup = self.worktrees.external_cleanup(&handle)?;
            let changed_files = self.worktrees.changed_files(&handle);
            plan["externalClosure"] = receipt;
            self.begin_worktree_operation(
                plan,
                common,
                WorktreeAction::Cleanup {
                    cleanup,
                    changed_files,
                },
            )?;
            if !self.reserve_worktree_operation(plan, &[&handle.worktree_path])? {
                plan["externalClosure"] = Value::Null;
                self.finish_worktree_operation(
                    plan,
                    &json!({"status":"stopped","reason":"worktree_resource_busy"}),
                )?;
                return Err(ProjectError::code("worktree_resource_busy"));
            }
            self.allow_worktree_dispatch(plan)?;
            self.reconcile_cleanup(plan, &handle)?;
        } else {
            plan["deliveryHandoff"] = receipt
        }
        plan["updatedAt"] = json!(now_iso());
        Ok(result(&plan["deliveryHandoff"]))
    }

    pub(super) fn base_receipt(
        plan: &Value,
        branch: &str,
        merge: &MergeIntent,
        outcome: &HandoffOutcome,
    ) -> Value {
        let mut receipt = Self::merge_receipt(plan, outcome);
        receipt["deliveryMode"] = json!("isolated_base_worktree");
        receipt["targetBranch"] = json!(branch);
        receipt["targetTip"] = json!(merge.before);
        receipt["expectedBaseBranch"] = json!(branch);
        receipt["baseBranchTip"] = json!(merge.before);
        if let HandoffOutcome::Merged { commit_sha } = outcome {
            receipt["deliveredTargetBranch"] = json!(branch);
            receipt["deliveredCommit"] = json!(commit_sha);
        }
        receipt
    }

    pub(super) fn deliver_branch(
        &self,
        plan: &mut Value,
        snapshot: &Value,
        publish: bool,
    ) -> Result<Value, ProjectError> {
        let (handle, common, _lock) = self.delivery_guard(plan)?;
        let mut live_snapshot = snapshot.clone();
        if !publish {
            // Re-observe under common_lock so an advancing base branch refreshes
            // cleanly and already-landed commits are detected before creating a merge.
            worktree::diagnose(&plan["deliveryBinding"], &mut live_snapshot);
            if live_snapshot["status"] == "already_landed" {
                live_snapshot["updatedAt"] = json!(now_iso());
                plan["deliveryHandoff"] = live_snapshot.clone();
                plan["updatedAt"] = live_snapshot["updatedAt"].clone();
                return Ok(result(&live_snapshot));
            }
        }
        let base = live_snapshot["expectedBaseBranch"]
            .as_str()
            .map(str::to_owned);
        let reference = plan["deliveryBinding"]["baseRef"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if !publish && live_snapshot["canMergeToBaseBranch"] != true {
            let mut receipt = live_snapshot;
            if base.is_none() {
                receipt["status"] = json!("stopped");
                receipt["stoppedReason"] = json!("base_branch_missing");
                receipt["reason"] = receipt["stoppedReason"].clone();
            }
            receipt["updatedAt"] = json!(now_iso());
            plan["deliveryHandoff"] = receipt.clone();
            return Ok(result(&receipt));
        }
        if !self.worktrees.worktree_is_clean(&handle)? {
            return Err(ProjectError::code("worktree_dirty"));
        }
        let incoming = self
            .reviewed_commit(
                plan,
                plan["resultAcceptance"]["acceptedAt"]
                    .as_str()
                    .unwrap_or_default(),
                &now_iso(),
            )
            .ok_or_else(|| ProjectError::code("handoff_evidence_required"))?;
        let before = if publish {
            handle.baseline_commit.clone()
        } else {
            let name = base
                .as_deref()
                .ok_or_else(|| ProjectError::code("base_branch_missing"))?;
            worktree::resolve_base_tip(&handle.repository_root, name, &reference)
                .ok_or_else(|| ProjectError::code("base_branch_missing"))?
        };
        let merge = MergeIntent { before, incoming };
        let path = handle
            .worktree_path
            .with_file_name(format!("merge-{}", uuid::Uuid::new_v4()));
        let action = if publish {
            WorktreeAction::Publish {
                incoming: merge.incoming.clone(),
            }
        } else {
            WorktreeAction::BaseMerge {
                merge: merge.clone(),
                branch: base.clone().unwrap_or_default(),
                path: path.clone(),
            }
        };
        self.begin_worktree_operation(plan, common, action)?;
        if !self.reserve_worktree_operation(plan, &[&handle.worktree_path])? {
            self.finish_worktree_operation(
                plan,
                &json!({"status":"stopped","reason":"worktree_resource_busy"}),
            )?;
            return Err(ProjectError::code("worktree_resource_busy"));
        }
        let operation = plan["worktreeOperation"]["operationId"]
            .as_str()
            .unwrap_or_default();
        if let Err(reason) = worktree::scan_handoff(
            &self.data_home,
            &handle,
            &merge,
            peer_runtime::sandbox_runtime::LifecycleIdentity {
                run: plan["planId"].as_str().unwrap_or_default(),
                attempt: &merge.incoming,
                lease: operation,
                effect: operation,
            },
        ) {
            self.finish_worktree_operation(plan, &json!({"status":"stopped","reason":reason}))?;
            return Err(ProjectError::code(reason));
        }
        self.allow_worktree_dispatch(plan)?;
        let receipt = if publish {
            match worktree::publish(
                &handle,
                plan["planId"].as_str().unwrap_or_default(),
                &merge.incoming,
                base.as_deref(),
            ) {
                Ok(receipt) => with_handoff_binding(receipt, &plan["deliveryBinding"]),
                Err(err) => {
                    self.finish_worktree_operation(
                        plan,
                        &json!({"status":"failed","reason":err.code}),
                    )?;
                    return Err(err);
                }
            }
        } else {
            let outcome = self
                .worktrees
                .merge_base(&handle, &reference, &merge, &path);
            Self::base_receipt(plan, base.as_deref().unwrap_or_default(), &merge, &outcome)
        };
        plan["deliveryHandoff"] = receipt.clone();
        if receipt["status"] == "reconciling" {
            self.persist_worktree_state(plan, None)?;
            self.protect_worktree_operation(plan)?;
        } else {
            self.finish_worktree_operation(plan, &receipt)?;
        }
        Ok(result(&receipt))
    }
}

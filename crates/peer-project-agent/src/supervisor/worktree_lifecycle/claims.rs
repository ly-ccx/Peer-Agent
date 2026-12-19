//! Claim and stop-receipt bridge to the existing device execution ledger.
use super::*;
use peer_protocol::{ExecutionResourceScope, SessionExecutionIdentity};
use peer_store::{ExecutionResourceStore, HostResourcePlan, ResourceReservation};

impl SessionSupervisor {
    pub(super) fn begin_worktree_operation(
        &self,
        plan: &mut Value,
        common: PathBuf,
        action: WorktreeAction,
    ) -> Result<(), ProjectError> {
        let operation = WorktreeOperation {
            operation_id: format!("worktree-{}", uuid::Uuid::new_v4()),
            binding_identity: sha256_json(&plan["deliveryBinding"]),
            repo_common_dir: common,
            generation: operation_generation(plan),
            started_at: now_iso(),
            action,
            dispatch_allowed: false,
            merge_process_stopped: false,
            verified_receipt: None,
        };
        plan["worktreeOperation"] = json!(operation);
        if let Some((id, _)) = plan["handoffOperations"].as_object().and_then(|ops| {
            ops.iter().find(|(_, op)| {
                op["receipt"].is_null()
                    && matches!(
                        op["action"].as_str(),
                        Some(
                            "merge_now"
                                | "merge_to_base_branch"
                                | "publish_branch_for_pr"
                                | "mark_already_landed"
                        )
                    )
            })
        }) {
            plan["worktreeOperation"]["cardOperationId"] = json!(id);
        }
        self.persist_worktree_state(plan, None)
    }

    fn operation_resource(
        plan: &Value,
        operation: &WorktreeOperation,
    ) -> Result<HostResourcePlan, ProjectError> {
        let origin = &plan["delegationOrigin"];
        let required = |field: &Value| {
            field
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| ProjectError::code("INVALID_PLAN"))
        };
        Ok(HostResourcePlan {
            execution: SessionExecutionIdentity {
                plan_id: required(&plan["planId"])?,
                session_id: required(&origin["sessionId"])?,
                execution_epoch: operation.operation_id.clone(),
                generation: Some(operation.operation_id.clone()),
                goal_revision: None,
            },
            directory: Some(operation.repo_common_dir.clone()),
            title: plan["title"]
                .as_str()
                .unwrap_or("Managed worktree")
                .to_owned(),
            workspace_id: required(&origin["workspaceId"])?,
            read_only: false,
        })
    }

    pub(super) fn read_worktree_operation(plan: &Value) -> Result<WorktreeOperation, ProjectError> {
        serde_json::from_value(plan["worktreeOperation"].clone())
            .map_err(|_| ProjectError::code("worktree_reconciliation_required"))
    }

    #[cfg(test)]
    pub(super) fn admit_worktree_operation(
        &self,
        plan: &mut Value,
        paths: &[&Path],
    ) -> Result<bool, ProjectError> {
        if !self.reserve_worktree_operation(plan, paths)? {
            return Ok(false);
        }
        self.allow_worktree_dispatch(plan)?;
        Ok(true)
    }

    pub(super) fn reserve_worktree_operation(
        &self,
        plan: &Value,
        paths: &[&Path],
    ) -> Result<bool, ProjectError> {
        let operation = Self::read_worktree_operation(plan)?;
        let owner = Self::operation_resource(plan, &operation)?;
        let scopes: Vec<_> = paths
            .iter()
            .map(|path| ExecutionResourceScope::Directory {
                path: path.to_string_lossy().into_owned(),
            })
            .collect();
        let mut store = ExecutionResourceStore::initialize(&self.data_home, None)
            .map_err(|error| ProjectError::code(error.code()))?;
        let result = store
            .reserve(
                &owner,
                ResourceReservation {
                    host_epoch: &operation.operation_id,
                    scopes: &scopes,
                    record_conflict: false,
                },
                &operation.started_at,
            )
            .map_err(|error| ProjectError::code(error.code()))?;
        Ok(result["allowed"] == true)
    }

    pub(super) fn allow_worktree_dispatch(&self, plan: &mut Value) -> Result<(), ProjectError> {
        self.authorize_plan(plan)?;
        plan["worktreeOperation"]["dispatchAllowed"] = json!(true);
        self.persist_worktree_state(plan, None)
    }

    pub(super) fn protect_worktree_operation(&self, plan: &Value) -> Result<(), ProjectError> {
        let operation = Self::read_worktree_operation(plan)?;
        let owner = Self::operation_resource(plan, &operation)?;
        ExecutionResourceStore::open_existing_writable(&self.data_home)
            .and_then(|mut store| {
                store.protect(
                    &owner,
                    Some(&operation.operation_id),
                    Some(&operation.operation_id),
                    "reconciling",
                    &[],
                    &now_iso(),
                )
            })
            .map_err(|error| ProjectError::code(error.code()))
    }

    fn release_worktree_claims(
        &self,
        plan: &Value,
        operation: &WorktreeOperation,
    ) -> Result<(), ProjectError> {
        let owner = Self::operation_resource(plan, operation)?;
        let mut store = ExecutionResourceStore::initialize(&self.data_home, None)
            .map_err(|error| ProjectError::code(error.code()))?;
        let claims = store
            .claims_for(&owner)
            .map_err(|error| ProjectError::code(error.code()))?;
        if claims.is_empty() {
            return Ok(());
        }
        let refs: Vec<_> = claims
            .iter()
            .map(|claim| {
                json!({
                    "claimId":claim["claimId"], "revision":claim["revision"]
                })
            })
            .collect();
        let receipt = json!({
            "receiptId": format!("settled-{}", operation.operation_id),
            "operationId":operation.operation_id, "scope":"managed_execution", "execution":owner.execution,
            "resourceClaims": refs, "unknownCalls": [], "admissionClosed":true, "runnerIdle":true, "schedulerIdle":true,
        });
        store
            .settle(&owner, &receipt, &[], &now_iso())
            .map_err(|error| ProjectError::code(error.code()))?;
        Ok(())
    }

    pub(super) fn finish_worktree_operation(
        &self,
        plan: &mut Value,
        receipt: &Value,
    ) -> Result<(), ProjectError> {
        // Settle the card in the same durable write as its Git receipt.
        // Recovery after that write may release claims but must not repeat the effect.
        if let Some(id) = plan["worktreeOperation"]["cardOperationId"]
            .as_str()
            .map(str::to_owned)
        {
            let fact = if receipt["status"] == "cleaned" {
                &plan["deliveryHandoff"]
            } else {
                receipt
            };
            let mut card = super::delivery::result(fact);
            card["operationId"] = json!(id);
            plan["handoffOperations"][&id]["receipt"] = card;
        }
        plan["worktreeOperation"]["verifiedReceipt"] = receipt.clone();
        self.persist_worktree_state(plan, None)?;
        self.release_worktree_claims(plan, &Self::read_worktree_operation(plan)?)?;
        let mut operation = std::mem::take(&mut plan["worktreeOperation"]);
        operation["receipt"] = receipt.clone();
        if !plan["worktreeOperationHistory"].is_array() {
            plan["worktreeOperationHistory"] = json!([]);
        }
        plan["worktreeOperationHistory"]
            .as_array_mut()
            .expect("initialized history")
            .push(operation);
        if !plan["delegationOrigin"]["matterId"].is_string() {
            plan["updatedAt"] = json!(now_iso());
        }
        self.persist_worktree_state(plan, None)
    }
}

//! Compatibility path for directory protection imported by the legacy scheduler.
use super::{ExecutionObligationService, host_resource_plan_from_plan};
use crate::ProjectError;
use peer_protocol::{
    ConversationDispatchPhase, NativeProcessState, normalize_session_execution_identity,
};
use peer_store::{ConversationStore, ExecutionResourceStore, StoreError};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashMap},
    path::Path,
};

pub(super) fn lookup(
    store: &ExecutionResourceStore,
    workspace_id: &str,
    claim_id: &str,
) -> Option<Value> {
    let hash = claim_id.strip_prefix("claim-")?;
    if hash.len() != 64 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    store
        .claim(claim_id)
        .ok()
        .flatten()
        .filter(|claim| claim["workspaceId"] == workspace_id)
}

pub(super) fn matches_plan(claim: &Value, plan: &Value) -> bool {
    host_resource_plan_from_plan(plan).is_some_and(|current| {
        !current.read_only
            && claim["workspaceId"] == current.workspace_id
            && normalize_session_execution_identity(&claim["execution"]).as_ref()
                == Some(&current.execution)
    })
}

pub(super) fn is_unproven(claim: &Value) -> bool {
    claim["hostEpoch"]
        .as_str()
        .zip(claim["workspaceId"].as_str())
        .is_some_and(|(epoch, workspace)| epoch.strip_prefix("unproven:") == Some(workspace))
        && claim["execution"]["executionEpoch"]
            .as_str()
            .is_some_and(|epoch| epoch.starts_with("legacy:"))
}

/// Unknown results in the native conversation journal stay there. Return
/// their references so the grant binds and displays them alongside the claim.
pub(super) fn stopped_calls(home: &Path, plan: &Value) -> Option<BTreeSet<String>> {
    if super::derive_ownership(plan) != "ended"
        || !matches!(
            plan["status"].as_str(),
            Some("cancelled" | "failed" | "completed" | "interrupted")
        )
        || matches!(
            plan["runner"]["status"].as_str(),
            Some("resuming" | "compacting" | "exploring" | "executing")
        )
    {
        return None;
    }
    let origin = &plan["delegationOrigin"];
    let conversations = ConversationStore::new(home);
    let mut unknown = BTreeSet::new();
    for conversation in [
        "workerConversationId",
        "verifierConversationId",
        "explorerConversationId",
    ]
    .into_iter()
    .filter_map(|key| origin[key].as_str())
    {
        let run = match conversations.read_conversation_execution(conversation) {
            Ok(None) | Err(StoreError::NotFound) => continue,
            Ok(Some(run)) => run,
            Err(_) => return None,
        };
        if run.permits_new_run() {
            continue;
        }
        if run.stop.is_none()
            || run.handles.iter().any(|handle| handle["state"] != "ended")
            || run.pending_tools.iter().any(|call| {
                call.native_process
                    .as_ref()
                    .is_some_and(|process| process.state != NativeProcessState::Ended)
            })
        {
            return None;
        }
        unknown.extend(
            run.pending_tools
                .into_iter()
                .filter(|call| call.phase != ConversationDispatchPhase::Prepared)
                .map(|call| call.tool_call_id),
        );
    }
    Some(unknown)
}

impl ExecutionObligationService<'_> {
    /// The user panel uses a claim from the failed tool as its anchor. Build
    /// the card from current host facts, including any other stale protections
    /// on the same directory. The card still requires a separate confirmation.
    pub async fn request_legacy_claim_closure(
        &self,
        workspace_id: &str,
        parent_conversation_id: &str,
        claim_id: &str,
    ) -> Result<Value, ProjectError> {
        let store = ExecutionResourceStore::open_existing(self.data_home)
            .map_err(|err| ProjectError::code(err.code()))?;
        let anchor = lookup(&store, workspace_id, claim_id)
            .filter(is_unproven)
            .ok_or_else(|| ProjectError::code("claim_not_found"))?;
        let active = store
            .snapshot()
            .map_err(|err| ProjectError::code(err.code()))?;
        let mut candidates: Vec<_> = active
            .iter()
            .filter(|claim| {
                claim["workspaceId"] == workspace_id
                    && claim["resourceRef"] == anchor["resourceRef"]
                    && claim["state"] == "reconciling"
                    && is_unproven(claim)
            })
            .collect();
        candidates.sort_by_key(|claim| {
            (
                claim["claimId"] != claim_id,
                claim["updatedAt"].as_str().unwrap_or(""),
                claim["claimId"].as_str().unwrap_or(""),
            )
        });
        let coord_state = self.coordination.read_state(workspace_id)?;
        // Prefer the live session index, but still open the Plan file for a
        // cancelled legacy claim when the index no longer lists it. Production
        // protections outlive the session projection.
        let listed: HashMap<String, Value> = self
            .supervisor
            .list_workspace_plans(workspace_id)
            .into_iter()
            .filter(|plan| {
                plan["delegationOrigin"]["parentConversationId"] == parent_conversation_id
            })
            .filter_map(|plan| Some((plan["planId"].as_str()?.to_owned(), plan)))
            .collect();
        let mut items = Vec::new();
        let mut loaded = HashMap::<String, Value>::new();
        for claim in candidates {
            let Some(plan_id) = claim["execution"]["planId"].as_str() else {
                continue;
            };
            let plan = if let Some(plan) = listed.get(plan_id).or_else(|| loaded.get(plan_id)) {
                plan.clone()
            } else if let Ok(plan) = self.supervisor.read_plan(plan_id) {
                if plan["delegationOrigin"]["parentConversationId"] != parent_conversation_id {
                    continue;
                }
                loaded.insert(plan_id.to_owned(), plan.clone());
                plan
            } else {
                continue;
            };
            if !matches_plan(claim, &plan) {
                continue;
            }
            let proof = self.live_proof_for_plan(&plan, &coord_state).await;
            let item = self.build_item_view(&plan, &coord_state, Some(&proof));
            if item["closeClaimAvailable"] != true
                || item["resource"]["claimId"] != claim["claimId"]
            {
                continue;
            }
            items.push(json!({
                "obligationId": item["obligationId"],
                "sessionId": item["sessionId"],
                "operationId": item["operationId"],
                "evidenceRevision": item["evidenceRevision"],
                "actions": ["close_claim", "acknowledge_unknown"],
            }));
            if items.len() == 20 {
                break;
            }
        }
        if items.is_empty() {
            return Err(ProjectError::code(if anchor["state"] == "released" {
                "claim_already_released"
            } else {
                "claim_not_closeable"
            }));
        }
        if let Some(grant) = self
            .pending_grants(workspace_id, Some(parent_conversation_id))
            .into_iter()
            .find(|grant| {
                grant["items"].as_array().is_some_and(|pending| {
                    pending.len() == items.len()
                        && items.iter().all(|item| {
                            pending.iter().any(|row| {
                                ["sessionId", "operationId", "evidenceRevision", "actions"]
                                    .iter()
                                    .all(|field| row[*field] == item[*field])
                            })
                        })
                })
            })
        {
            return Ok(json!({"ok": true, "grantId": grant["grantId"], "status": "pending"}));
        }
        self.request_authorization(workspace_id, parent_conversation_id, &items)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_plan_cannot_offer_closure_while_its_execution_is_running() {
        let home = tempfile::tempdir().unwrap();
        let mut plan = json!({
            "status": "cancelled",
            "delegationOrigin": {"phase": "running"},
        });
        assert!(stopped_calls(home.path(), &plan).is_none());
        plan["delegationOrigin"]["phase"] = json!("cancelled");
        plan["runner"]["status"] = json!("resuming");
        assert!(stopped_calls(home.path(), &plan).is_none());
        plan["runner"]["status"] = json!("cancelled");
        assert_eq!(stopped_calls(home.path(), &plan), Some(BTreeSet::new()));
    }
}

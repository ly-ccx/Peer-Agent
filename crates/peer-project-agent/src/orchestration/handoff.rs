//! Select a single eligible card within the bound Matter. Card dispatch
//! revalidates its identity under the plan transition lock and owns Git effects.
use crate::{
    ProjectError, SessionSupervisor,
    acceptance::{HandoffAction, HandoffCardRequest, build_handoff_fact, handoff_actions},
};
use serde_json::{Value, json};
use std::path::Path;

fn diagnostic(h: &Value, active: bool) -> Value {
    let actions = handoff_actions(h)
        .iter()
        .filter_map(|a| match a {
            HandoffAction::RecheckTarget => Some("recheck"),
            HandoffAction::MarkAlreadyLanded => Some("mark_already_landed"),
            HandoffAction::MergeToBaseBranch if h["canMergeToBaseBranch"] == true => {
                Some("merge_to_base_branch")
            }
            HandoffAction::PublishBranchForPr => Some("publish_branch_for_pr"),
            _ => None,
        })
        .filter(|_| active)
        .collect::<Vec<_>>();
    json!({"status":h["status"],"targetBranch":h["targetBranch"],"baseBranch":h["expectedBaseBranch"],
        "branchMismatch":h["branchMismatch"]==true,"alreadyLanded":h["alreadyLandedOn"].is_object()||h["status"]=="already_landed"||h["landedCommit"].is_string(),
        "reasonCode":h.get("stoppedReason").or_else(||h.get("reason")),"availableActions":actions})
}

pub(super) fn inspect(plan: &Value) -> Value {
    let sid = crate::matter::spec_files::canonical_matter_run_id(plan).unwrap_or_default();
    match build_handoff_fact(plan, sid) {
        Some(fact) => diagnostic(&fact.handoff, !fact.deferred),
        None => diagnostic(&plan["deliveryHandoff"], false),
    }
}

pub(super) fn resolve(
    supervisor: &SessionSupervisor,
    home: &Path,
    ws: &str,
    id: &str,
    p: &Value,
    op: &str,
    revision: u64,
) -> Result<Value, ProjectError> {
    let invalid = || ProjectError::code("INVALID_INPUT");
    let action = match p["action"].as_str() {
        Some("recheck") => HandoffAction::RecheckTarget,
        Some("merge_to_base_branch") => HandoffAction::MergeToBaseBranch,
        Some("publish_branch_for_pr") => HandoffAction::PublishBranchForPr,
        Some("mark_already_landed") => HandoffAction::MarkAlreadyLanded,
        _ => return Err(invalid()),
    };
    let cleanup = p
        .get("cleanup_worktree")
        .map(|v| v.as_bool().ok_or_else(invalid))
        .transpose()?;
    if cleanup.is_some() && action != HandoffAction::MarkAlreadyLanded
        || p.get("remote")
            .is_some_and(|v| v != "origin" || action != HandoffAction::PublishBranchForPr)
    {
        return Err(invalid());
    }
    let mut candidates = supervisor
        .list_workspace_plans(ws)
        .into_iter()
        .filter_map(|plan| {
            let origin = &plan["delegationOrigin"];
            if origin["workspaceId"] != ws || origin["matterId"] != id {
                return None;
            }
            let sid = crate::matter::spec_files::canonical_matter_run_id(&plan)?;
            let fact = build_handoff_fact(&plan, sid)?;
            (!fact.deferred).then(|| (sid.to_owned(), fact))
        });
    let (sid, fact) = candidates
        .next()
        .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
    if candidates.next().is_some() {
        return Err(ProjectError::code("AMBIGUOUS_SELECTOR"));
    }
    let request = HandoffCardRequest {
        workspace_id: ws.into(),
        card_id: format!("card:question:{sid}:{}", fact.question_id),
        session_id: sid,
        question_id: fact.question_id,
        operation_id: op.into(),
        action,
        confirm_discard: false,
        cleanup_worktree: cleanup,
        expected_target_branch: fact.handoff["targetBranch"].as_str().map(str::to_owned),
        expected_target_tip: fact.handoff["targetTip"].as_str().map(str::to_owned),
    };
    let receipt = supervisor
        .run_handoff_card(
            &request,
            || {
                peer_store::PolicyStore::new(home)
                    .read_existing(ws)
                    .is_ok_and(|p| p.revision == revision)
            },
            Some(id),
        )
        .map_err(|e| match e.code {
            "HANDOFF_RECONCILIATION_REQUIRED" => ProjectError::code("OUTCOME_UNKNOWN"),
            "HANDOFF_ACTION_NOT_ALLOWED" | "STALE_HANDOFF_CARD" | "HANDOFF_TARGET_MISMATCH" => {
                ProjectError::code("VERSION_CONFLICT")
            }
            code if peer_protocol::orchestration::normalize(code) == "INTERNAL" => {
                ProjectError::code("SOURCE_UNAVAILABLE")
            }
            _ => e,
        })?;
    // Keep the binding for receipts which omit it, but don't inherit a previous
    // stop reason or mismatch when the isolated target is the base branch.
    let previous = fact.handoff;
    let mut h = json!({"targetBranch":previous["targetBranch"],"expectedBaseBranch":previous["expectedBaseBranch"],"branchMismatch":previous["branchMismatch"]});
    let source = receipt.get("handoff").unwrap_or(&receipt);
    if let Some(obj) = source.as_object() {
        h.as_object_mut().unwrap().extend(obj.clone());
    }
    h["status"] = receipt["status"].clone();
    if h["deliveryMode"] == "isolated_base_worktree" {
        h["branchMismatch"] = false.into();
    }
    if receipt["status"] == "failed"
        || receipt["status"] == "reconciling"
        || receipt["status"] == "stopped" && action != HandoffAction::RecheckTarget
    {
        let reason = receipt
            .get("reason")
            .or_else(|| receipt.get("stoppedReason"));
        let code = if receipt["status"] == "reconciling" {
            "OUTCOME_UNKNOWN"
        } else {
            "VERSION_CONFLICT"
        };
        return Ok(
            json!({"ok":false,"code":code,"details":{"causeCode":reason},"reasonCode":reason,"handoff":diagnostic(&h,true)}),
        );
    }
    let mut result = json!({"matterId":id,"status":receipt["status"],"handoff":diagnostic(&h,matches!(receipt["status"].as_str(),Some("stopped"|"already_landed"|"published_branch"|"ready")))});
    for k in [
        "worktreeCleaned",
        "publishedBranch",
        "publishedRemote",
        "publishedCommit",
        "compareUrl",
        "landedCommit",
        "mergeCommit",
        "deliveryMode",
        "deliveredCommit",
        "deliveredTargetBranch",
    ] {
        if let Some(value) = receipt.get(k) {
            result[k] = value.clone();
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worktree_show_keeps_history_and_resolve_rejects_another_operation() {
        let home = tempfile::tempdir().unwrap();
        let supervisor = SessionSupervisor::new(home.path(), None);
        let plan = json!({
            "planId":"plan-1", "sessionId":"task-1", "workspaceId":"ws", "status":"completed",
            "delegationOrigin":{"sessionId":"task-1","workspaceId":"ws","matterId":"matter-1",
                "parentConversationId":"parent","phase":"completed"},
            "resultAcceptance":{"acceptedAt":"2026-12-13T10:00:00Z"},
            "deliveryBinding":{"worktreePath":"retained"},
            "deliveryHandoff":{"status":"closed_external","landedRef":"origin/main",
                "landedCommit":"abc123","matchKind":"ancestor","worktreeCleaned":false}
        });
        // A stale v9 card remains inspectable but cannot become a live plan.
        let legacy = home.path().join("goal-plans");
        std::fs::create_dir_all(&legacy).unwrap();
        let source = legacy.join("plan-1.json");
        let bytes = serde_json::to_vec(&plan).unwrap();
        std::fs::write(&source, &bytes).unwrap();
        std::fs::write(legacy.join("index.jsonl"), "{\"planId\":\"plan-1\"}\n").unwrap();
        assert!(supervisor.save_plan_json(&plan).is_err());
        assert!(supervisor.list_workspace_plans("ws").is_empty());
        let diagnostic = inspect(&plan);
        assert_eq!(diagnostic["status"], "closed_external");
        assert_eq!(diagnostic["alreadyLanded"], true);
        assert_eq!(diagnostic["availableActions"], json!([]));
        let err = resolve(
            &supervisor,
            home.path(),
            "ws",
            "matter-1",
            &json!({"action":"mark_already_landed"}),
            "second",
            1,
        )
        .unwrap_err();
        assert_eq!(err.code, "NOT_FOUND");
        assert_eq!(std::fs::read(source).unwrap(), bytes);
    }
}

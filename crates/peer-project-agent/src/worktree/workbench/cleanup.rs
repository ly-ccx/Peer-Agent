use super::*;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(crate) struct Previews(HashMap<String, Preview>);
#[derive(Clone)]
pub(crate) struct Preview {
    principal: String,
    scope: String,
    policy_revision: u64,
    pub tree_id: String,
    pub version: u64,
    deadline: Instant,
    pub snapshot: Value,
}
impl Previews {
    pub(crate) fn issue(
        &mut self,
        ws: &str,
        principal: &str,
        revision: u64,
        tree: &Tree,
        snapshot: Value,
    ) -> Result<Value, ProjectError> {
        self.0.retain(|_, p| p.deadline > Instant::now());
        if self.0.len() >= 1024 {
            return Err(ProjectError::code("RATE_LIMITED"));
        }
        let id = uuid::Uuid::new_v4().to_string();
        let keep = snapshot["git"]["branchWillBeRetained"] == true;
        let target = json!({"branchWillBeRetained":keep,"branchReason":keep.then_some("branch_has_commits"),"worktreeId":tree.binding.id,"version":tree.binding.version,"head":snapshot["git"]["commit"],"decision":snapshot["decision"],"reasons":snapshot["reasons"]});
        self.0.insert(
            id.clone(),
            Preview {
                principal: principal.into(),
                scope: ws.into(),
                policy_revision: revision,
                tree_id: tree.binding.id.clone(),
                version: tree.binding.version,
                snapshot,
                deadline: Instant::now() + Duration::from_secs(300),
            },
        );
        Ok(
            json!({"previewId":id,"expiresAt":(chrono::Utc::now()+chrono::Duration::minutes(5)).to_rfc3339(),"targets":[target]}),
        )
    }
    pub(crate) fn get(
        &self,
        ws: &str,
        principal: &str,
        revision: u64,
        p: &Value,
    ) -> Result<Preview, ProjectError> {
        let preview = self
            .0
            .get(
                p["previewId"]
                    .as_str()
                    .ok_or_else(|| ProjectError::code("INVALID_INPUT"))?,
            )
            .ok_or_else(|| ProjectError::code("VERSION_CONFLICT"))?;
        if preview.scope != ws || preview.principal != principal {
            return Err(ProjectError::code("PERMISSION_DENIED"));
        }
        if preview.deadline <= Instant::now()
            || preview.policy_revision != revision
            || p["worktreeId"] != preview.tree_id
            || p["expectedVersion"] != preview.version
        {
            return Err(ProjectError::code("VERSION_CONFLICT"));
        }
        Ok(preview.clone())
    }
}
pub(crate) fn git_snapshot(
    adapter: &GoalWorktreeAdapter,
    plan: &Value,
    handle: &WorktreeHandle,
) -> Result<Value, ProjectError> {
    let invalid = || ProjectError::code("worktree_identity_mismatch");
    let id = plan["planId"].as_str().ok_or_else(invalid)?;
    adapter.check_matter_cleanup_path(handle, id)?;
    let path = &handle.worktree_path;
    if !handle
        .branch
        .starts_with(&format!("{}/task/", adapter.branch_prefix))
        || !handle
            .branch
            .ends_with(&format!("-{}", task_branch_suffix(id)))
        || handle.target_branch.is_empty()
        || !lifecycle::metadata_idle(path)?
        || adapter.target_has_unfinished_git_operation(handle)?
        || !verify_binding(&plan["deliveryBinding"])
    {
        return Err(invalid());
    }
    let tip = resolve_commit(
        &handle.repository_root,
        &format!("refs/heads/{}", handle.target_branch),
    )
    .ok_or_else(invalid)?;
    let mut git = candidate_worktree_revision(&plan["deliveryBinding"]).ok_or_else(invalid)?;
    let ignored = local_checkout_git(
        path,
        &[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "-z",
        ],
    )
    .map_err(|_| invalid())?;
    if !ignored.is_empty() {
        return Err(ProjectError::code("ignored_files"));
    }
    let intent = adapter.plan_matter_cleanup(handle, id, Some(true), None, None)?;
    if git["commit"] != intent.task_head {
        return Err(invalid());
    }
    git["branchWillBeRetained"] = json!(intent.has_task_commits(handle));
    git["targetTip"] = json!(tip);
    Ok(git)
}

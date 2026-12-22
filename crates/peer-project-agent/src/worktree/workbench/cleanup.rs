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
        let count = snapshot["git"]["ignoredFilesCount"]
            .as_u64()
            .unwrap_or_default();
        let mut target = json!({"ignoredFilesCount":count,"willRemoveIgnoredFiles":count>0 && snapshot["decision"]=="remove","branchWillBeRetained":keep,"branchReason":keep.then_some("branch_has_commits"),"worktreeId":tree.binding.id,"version":tree.binding.version,"head":snapshot["git"]["commit"],"decision":snapshot["decision"],"reasons":snapshot["reasons"]});
        if snapshot["reasons"] == json!(["ignored_files"])
            && snapshot["policy"] == peer_protocol::orchestration::STRICT
        {
            target["suggestedPolicy"] = json!(peer_protocol::orchestration::SAFE);
        }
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
pub(crate) fn handoff_closed_external_landed(plan: &Value) -> bool {
    let handoff = &plan["deliveryHandoff"];
    handoff["status"] == "closed_external"
        && (handoff["alreadyLanded"] == true
            || handoff["alreadyLandedOn"].is_object()
            || handoff["landedCommit"].as_str().is_some_and(valid_oid))
}

fn push_unique_commit(tips: &mut Vec<String>, tip: Option<String>) {
    if let Some(tip) = tip
        && !tips.contains(&tip)
    {
        tips.push(tip);
    }
}

fn resolve_authoritative_branch_tips(
    repo: &Path,
    reference: &str,
    task_branch: &str,
    tips: &mut Vec<String>,
) {
    let reference = reference.trim();
    if reference.is_empty() {
        return;
    }
    let normalized = expected_branch(reference);
    if normalized == Some(task_branch) {
        return;
    }
    if reference.starts_with("refs/remotes/") && safe_base_ref(reference) {
        push_unique_commit(tips, resolve_commit(repo, reference));
    }
    if let Some(branch) = normalized {
        push_unique_commit(tips, resolve_commit(repo, &format!("refs/heads/{branch}")));
        push_unique_commit(
            tips,
            resolve_commit(repo, &format!("refs/remotes/origin/{branch}")),
        );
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
    let repo = &handle.repository_root;
    let target_tip = resolve_commit(repo, &format!("refs/heads/{}", handle.target_branch));
    let mut authoritative_tips = Vec::new();
    push_unique_commit(&mut authoritative_tips, target_tip.clone());
    if let Some(base_ref) = plan["deliveryBinding"]["baseRef"].as_str() {
        resolve_authoritative_branch_tips(repo, base_ref, &handle.branch, &mut authoritative_tips);
    }
    let handoff = &plan["deliveryHandoff"];
    for field in ["targetBranch", "deliveredTargetBranch", "landedRef"] {
        if let Some(reference) = handoff[field].as_str() {
            resolve_authoritative_branch_tips(
                repo,
                reference,
                &handle.branch,
                &mut authoritative_tips,
            );
        }
    }
    let closed_external_landed = handoff_closed_external_landed(plan);
    let handoff_delivered = handoff["status"] == "delivered";
    let mut landed_commit_tip = None;
    if handoff_delivered || closed_external_landed {
        if let Some(sha) = handoff["landedCommit"].as_str().filter(|s| valid_oid(s))
            && let Some(resolved) = resolve_commit(repo, sha)
        {
            landed_commit_tip = Some(resolved.clone());
            push_unique_commit(&mut authoritative_tips, Some(resolved));
        }
        if handoff_delivered {
            for field in ["commitSha", "deliveredCommit"] {
                if let Some(sha) = handoff[field].as_str().filter(|s| valid_oid(s)) {
                    push_unique_commit(&mut authoritative_tips, resolve_commit(repo, sha));
                }
            }
        }
    }
    let mut git = candidate_worktree_revision(&plan["deliveryBinding"]).ok_or_else(invalid)?;
    let head_commit = git["commit"].as_str().ok_or_else(invalid)?.to_owned();
    let no_new_commits = head_commit == handle.baseline_commit;
    if target_tip.is_none() && authoritative_tips.is_empty() && !no_new_commits {
        return Err(invalid());
    }
    let (count, digest) = ignored_output(path)?;
    git["ignoredFilesCount"] = json!(count);
    git["ignoredDigest"] = json!(digest);
    git["dirty"] = json!(lifecycle::dirty_summary(path)?);
    let ancestor_of_target = authoritative_tips
        .iter()
        .any(|tip| run_git(path, &["merge-base", "--is-ancestor", "HEAD", tip]).is_ok());
    let patch_equivalent_landed = !no_new_commits
        && !ancestor_of_target
        && closed_external_landed
        && landed_commit_tip.as_deref().is_some_and(|tip| {
            local_checkout_git(
                repo,
                &["cherry", tip, &head_commit, &handle.baseline_commit],
            )
            .is_ok_and(|out| !out.is_empty() && out.lines().all(|line| line.starts_with("- ")))
        });
    git["merged"] = json!(no_new_commits || ancestor_of_target || patch_equivalent_landed);
    let intent = adapter.plan_matter_cleanup(handle, id, Some(true), None, None, None)?;
    if git["commit"] != intent.task_head {
        return Err(invalid());
    }
    git["branchWillBeRetained"] = json!(intent.has_task_commits(handle));
    git["targetTip"] = json!(target_tip.or_else(|| authoritative_tips.into_iter().next()));
    Ok(git)
}

pub(in crate::worktree) fn ignored_output(path: &Path) -> Result<(usize, String), ProjectError> {
    let raw = local_checkout_git(
        path,
        &[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "-z",
        ],
    )?;
    Ok((
        raw.split_terminator('\0').count(),
        crate::sha256_hex(raw.as_bytes()),
    ))
}

/// A Matter can be delivered with its reviewed branch retained. Require the
/// authoritative receipt for this exact run, never just a terminal plan state.
pub(crate) fn delivered_head(home: &Path, plan: &Value) -> Option<String> {
    let handoff = &plan["deliveryHandoff"];
    if handoff["status"] == "delivered"
        && let Some(sha) = handoff["commitSha"].as_str().filter(|s| valid_oid(s))
    {
        return Some(sha.to_owned());
    }
    let origin = &plan["delegationOrigin"];
    let ws = origin["workspaceId"].as_str()?;
    let id = origin["matterId"].as_str()?;
    let session = origin["sessionId"].as_str()?;
    let epoch = origin["followUpEpoch"].as_u64().unwrap_or_default();
    let doc = MatterStore::new(home)
        .read(ws, |r| r.ok_or(MatterStoreError::NotFound)?.get(id))
        .ok()?;
    let receipt = &doc["delivery"];
    if doc["status"] != "delivered"
        || receipt["trust"] != "verified"
        || receipt["sessionId"] != session
        || receipt["followUpEpoch"] != epoch
    {
        return None;
    }
    receipt["commit"]
        .as_str()
        .filter(|s| valid_oid(s))
        .map(String::from)
}

/// Detached or dirty checkouts can report their HEAD without becoming eligible
/// for cleanup. Never follow a substituted checkout or a parent repository.
pub(crate) fn observed_head(
    home: &Path,
    supervisor: &SessionSupervisor,
    plan: &Value,
) -> Option<String> {
    let h = supervisor.worktree_handle_from_plan(plan, false).ok()??;
    let path = &h.worktree_path;
    if let Err(e) = std::fs::symlink_metadata(path) {
        if e.kind() != std::io::ErrorKind::NotFound {
            return None;
        }
        return delivered_head(home, plan).or_else(|| {
            plan["worktreeCleanup"]["taskHead"]
                .as_str()
                .filter(|s| valid_oid(s))
                .map(String::from)
        });
    }
    let common = git_path(&h.repository_root, "--git-common-dir")?;
    if path.canonicalize().ok()?.as_path() != path
        || git_path(path, "--show-toplevel")? != *path
        || git_path(path, "--git-common-dir")? != common
        || git_path(path, "--absolute-git-dir")?.parent()? != common.join("worktrees")
    {
        return None;
    }
    resolve_commit(path, "HEAD")
}

pub(crate) fn owner_counts(
    handle: &WorktreeHandle,
    exists: bool,
) -> Result<(usize, usize), ProjectError> {
    let dirty = if exists {
        local_checkout_git(
            &handle.worktree_path,
            &[
                "--no-optional-locks",
                "status",
                "--porcelain=v1",
                "--no-renames",
                "--ignored",
                "--untracked-files=all",
                "--ignore-submodules=none",
            ],
        )?
        .lines()
        .count()
    } else {
        0
    };
    let ahead =
        if !exists && recovery::branch_tip(&handle.repository_root, &handle.branch)?.is_none() {
            0
        } else {
            local_checkout_git(
                &handle.repository_root,
                &[
                    "rev-list",
                    "--count",
                    &format!(
                        "refs/heads/{}..refs/heads/{}",
                        handle.target_branch, handle.branch
                    ),
                ],
            )?
            .trim()
            .parse()
            .map_err(|_| ProjectError::code("OUTCOME_UNKNOWN"))?
        };
    Ok((dirty, ahead))
}

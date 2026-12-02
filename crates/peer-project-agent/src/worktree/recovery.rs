//! Verify Git's current state while the failed attempt still excludes writers.
use super::*;

pub(super) fn checkout_path(path: &Path) -> Result<String, ProjectError> {
    let identity = peer_store::directory_resource(path, true).map_err(resource_error)?;
    identity
        .resource_ref
        .strip_prefix("directory:")
        .map(str::to_owned)
        .ok_or_else(|| ProjectError::code("WORKTREE_PATH_INVALID"))
}

pub(super) fn path_present(path: &Path) -> Result<bool, ProjectError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(ProjectError::new("IO_ERROR", error.to_string())),
    }
}

pub(super) fn registered_worktree(path: &Path, repository: &Path) -> Result<bool, ProjectError> {
    let expected = checkout_path(path)?;
    let list = run_git(repository, &["worktree", "list", "--porcelain", "-z"])?;
    for path in list
        .split('\0')
        .filter_map(|line| line.strip_prefix("worktree "))
    {
        if checkout_path(Path::new(path))? == expected {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn branch_tip(repository: &Path, branch: &str) -> Result<Option<String>, ProjectError> {
    let reference = format!("refs/heads/{branch}");
    let args = ["show-ref", "--verify", "--quiet", &reference];
    let output = git_output(repository, &args).map_err(git_io_error)?;
    if output.status.code() == Some(1) {
        return Ok(None);
    }
    git_result(output)?;
    Ok(Some(run_git(
        repository,
        &["rev-parse", "--verify", &reference],
    )?))
}

pub(super) fn merge_pending(repository: &Path) -> Result<bool, ProjectError> {
    let marker = run_git(
        repository,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "MERGE_HEAD",
        ],
    )?;
    path_present(Path::new(&marker))
}

fn clean_branch(path: &Path, branch: &str) -> Result<bool, ProjectError> {
    let current = run_git(path, &["symbolic-ref", "--short", "HEAD"])?;
    Ok(current == branch
        && !merge_pending(path)?
        && local_checkout_git(path, &["status", "--porcelain"])?.is_empty())
}

pub(super) fn handoff_commit(
    repository: &Path,
    branch: &str,
    before: &str,
    incoming: &str,
) -> Result<Option<String>, ProjectError> {
    if !clean_branch(repository, branch)? {
        return Ok(None);
    }
    let tip = run_git(repository, &["rev-parse", "HEAD"])?;
    if tip == incoming {
        return Ok(Some(tip));
    }
    if tip != before {
        let lineage = run_git(repository, &["rev-list", "--parents", "-n", "1", "HEAD"])?;
        if lineage
            .split_whitespace()
            .eq([tip.as_str(), before, incoming])
        {
            return Ok(Some(tip));
        }
    }
    Ok(None)
}

pub(super) fn reconcile(
    store: &mut ExecutionResourceStore,
    owner: &ExecutionResourceOwner,
    checkout: &Path,
    repository: &Path,
    branch: Option<&str>,
) -> Result<Option<WorktreeOperationIntent>, ProjectError> {
    let Some(stopped) = store.stopped_worktree(owner).map_err(resource_error)? else {
        return Ok(None);
    };
    let branch = branch.ok_or_else(|| ProjectError::code("WORKTREE_BRANCH_UNAVAILABLE"))?;
    let intent = stopped.intent().clone();
    let outcome = observed_outcome(&intent, checkout, repository, branch)?
        .ok_or_else(|| ProjectError::code("execution_outcome_unknown"))?;
    store
        .reconcile_stopped_worktree(stopped, outcome, &now_iso())
        .map_err(resource_error)?;
    Ok((outcome == WorktreeReconciliation::Completed).then_some(intent))
}

fn observed_outcome(
    intent: &WorktreeOperationIntent,
    checkout: &Path,
    repository: &Path,
    branch: &str,
) -> Result<Option<WorktreeReconciliation>, ProjectError> {
    use WorktreeReconciliation::{Completed, Unchanged};

    let outcome = match intent {
        WorktreeOperationIntent::Prepare { base, .. } => {
            if git_path(repository, "--git-common-dir")
                .is_some_and(|common| verify_worktree(checkout, repository, &common, branch, base))
                && clean_branch(checkout, branch)?
                && run_git(checkout, &["rev-parse", "HEAD"])? == *base
            {
                Some(Completed)
            } else if !path_present(checkout)?
                && !registered_worktree(checkout, repository)?
                && branch_tip(repository, branch)?.is_none()
            {
                Some(Unchanged)
            } else {
                None
            }
        }
        WorktreeOperationIntent::Cleanup { before } => {
            if branch_tip(repository, branch)?.as_ref() != Some(before) {
                return Ok(None);
            }
            if !path_present(checkout)? && !registered_worktree(checkout, repository)? {
                Some(Completed)
            } else if git_path(repository, "--git-common-dir").is_some_and(|common| {
                verify_worktree(checkout, repository, &common, branch, before)
            }) && clean_branch(checkout, branch)?
                && run_git(checkout, &["rev-parse", "HEAD"])? == *before
            {
                Some(Unchanged)
            } else {
                None
            }
        }
        WorktreeOperationIntent::Handoff { before, incoming } => {
            if !clean_branch(checkout, branch)? {
                return Ok(None);
            }
            if run_git(checkout, &["rev-parse", "HEAD"])? == *before {
                Some(Unchanged)
            } else {
                handoff_commit(checkout, branch, before, incoming)?.map(|_| Completed)
            }
        }
    };
    Ok(outcome)
}

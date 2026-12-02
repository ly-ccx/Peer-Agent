//! Git-side observation and mutation. The supervisor owns authorization and
//! persists each operation before invoking this module.
use super::*;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MergeIntent {
    pub before: String,
    pub incoming: String,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DeliverySnapshot {
    pub task_head: String,
    pub base_sha: String,
    pub diff_sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_tip: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CleanupIntent {
    pub task_head: String,
    pub discard: bool,
}

fn status(path: &Path, include_ignored: bool) -> Result<bool, ProjectError> {
    let mut args = vec![
        "status",
        "--porcelain=v1",
        "--untracked-files=all",
        "--ignore-submodules=none",
    ];
    if include_ignored {
        args.push("--ignored");
    }
    safe_git(path, &args).map(|output| output.is_empty())
}

fn safe_git(path: &Path, args: &[&str]) -> Result<String, ProjectError> {
    local_checkout_git(path, args).map_err(|err| ProjectError::code(err.code))
}

fn absent(path: &Path) -> Result<bool, ProjectError> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(_) => Err(ProjectError::code("worktree_state_unavailable")),
        Ok(_) => Ok(false),
    }
}

pub(super) fn metadata_idle(path: &Path) -> Result<bool, ProjectError> {
    let git_dir = git_path(path, "--absolute-git-dir")
        .ok_or_else(|| ProjectError::code("worktree_state_unavailable"))?;
    for marker in [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "REBASE_HEAD",
        "rebase-apply",
        "rebase-merge",
        "sequencer",
        "BISECT_LOG",
        "index.lock",
    ] {
        if !absent(&git_dir.join(marker))? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn clean(path: &Path, include_ignored: bool) -> Result<bool, ProjectError> {
    Ok(metadata_idle(path)? && status(path, include_ignored)?)
}

fn target_branch(handle: &WorktreeHandle) -> bool {
    current_branch(&handle.repository_root)
        .ok()
        .flatten()
        .as_deref()
        == Some(&handle.target_branch)
}

fn branch_tip(handle: &WorktreeHandle) -> Option<String> {
    resolve_commit(
        &handle.repository_root,
        &format!("refs/heads/{}", handle.branch),
    )
}

fn stopped(reason: &'static str, detail: &str) -> HandoffOutcome {
    HandoffOutcome::Stopped {
        reason,
        detail: detail.to_owned(),
    }
}

fn uncertain() -> HandoffOutcome {
    stopped(
        "handoff_reconciliation_required",
        "The host could not verify the target checkout after the merge attempt.",
    )
}

fn clean_target(handle: &WorktreeHandle, tip: &str) -> Result<bool, ProjectError> {
    Ok(target_branch(handle)
        && resolve_commit(&handle.repository_root, "HEAD").as_deref() == Some(tip)
        && clean(&handle.repository_root, false)?
        && safe_git(&handle.repository_root, &["ls-files", "--unmerged"])?.is_empty())
}

fn registered_tree(handle: &WorktreeHandle) -> Result<bool, ProjectError> {
    let list = safe_git(
        &handle.repository_root,
        &["worktree", "list", "--porcelain", "-z"],
    )?;
    let expected = git_path_arg(&handle.worktree_path)
        .ok_or_else(|| ProjectError::code("worktree_state_unavailable"))?;
    let wanted = format!("branch refs/heads/{}", handle.branch);
    let mut exact = false;
    for entry in list.split("\0\0") {
        let mut fields = entry.split('\0');
        let Some(path) = fields
            .next()
            .and_then(|value| value.strip_prefix("worktree "))
        else {
            continue;
        };
        let path = Path::new(path);
        let same_path = path == Path::new(expected.as_ref())
            || path.canonicalize().as_deref().ok() == Some(&handle.worktree_path);
        let same_branch = fields.any(|value| value == wanted);
        match (same_path, same_branch) {
            (true, true) if !exact => exact = true,
            (true, _) | (_, true) => return Err(ProjectError::code("worktree_identity_mismatch")),
            _ => (),
        }
    }
    Ok(exact)
}

impl GoalWorktreeAdapter {
    pub(crate) fn common_lock(&self, common: &Path) -> Result<fs::File, ProjectError> {
        let io = |_| ProjectError::code("worktree_resource_lock_unavailable");
        let digest = format!(
            "{:x}",
            Sha256::digest(common.as_os_str().as_encoded_bytes())
        );
        fs::create_dir_all(&self.management_locks).map_err(io)?;
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.management_locks.join(digest))
            .map_err(io)?;
        fs2::FileExt::try_lock_exclusive(&file).map_err(|err| {
            if err.kind() == fs2::lock_contended_error().kind() {
                ProjectError::code("worktree_resource_busy")
            } else {
                io(err)
            }
        })?;
        Ok(file)
    }

    pub(crate) fn canonical_common(handle: &WorktreeHandle) -> Result<PathBuf, ProjectError> {
        if git_path(&handle.repository_root, "--show-toplevel").as_deref()
            != Some(handle.repository_root.as_path())
        {
            return Err(ProjectError::code("worktree_identity_mismatch"));
        }
        git_path(&handle.repository_root, "--git-common-dir")
            .ok_or_else(|| ProjectError::code("worktree_identity_mismatch"))
    }

    pub(crate) fn verify_target_tip(
        &self,
        handle: &WorktreeHandle,
        before: &str,
    ) -> Result<Option<HandoffOutcome>, ProjectError> {
        if handle.target_branch.is_empty() {
            return Ok(Some(stopped(
                "target_branch_unbound",
                "A named target branch is required.",
            )));
        }
        if !target_branch(handle) {
            return Ok(Some(stopped(
                "target_branch_changed",
                "The target checkout switched branches.",
            )));
        }
        if !valid_oid(before)
            || resolve_commit(&handle.repository_root, "HEAD").as_deref() != Some(before)
        {
            return Ok(Some(stopped(
                "target_tip_changed",
                "The target branch tip changed after binding.",
            )));
        }
        if !clean(&handle.repository_root, false)? {
            return Ok(Some(stopped(
                "target_workspace_dirty",
                "The target checkout has local changes or an unfinished Git operation.",
            )));
        }
        Ok(None)
    }

    pub(crate) fn worktree_is_clean(&self, handle: &WorktreeHandle) -> Result<bool, ProjectError> {
        clean(&handle.worktree_path, false)
    }

    pub(crate) fn target_tip_for_repair(
        &self,
        handle: &WorktreeHandle,
    ) -> Result<String, ProjectError> {
        let tip = resolve_commit(&handle.repository_root, "HEAD")
            .ok_or_else(|| ProjectError::code("target_tip_changed"))?;
        if let Some(HandoffOutcome::Stopped { reason, detail }) =
            self.verify_target_tip(handle, &tip)?
        {
            return Err(ProjectError::new(reason, detail));
        }
        Ok(tip)
    }

    pub(crate) fn delivery_snapshot(
        &self,
        handle: &WorktreeHandle,
        repair_tip: Option<&str>,
    ) -> Result<Option<DeliverySnapshot>, ProjectError> {
        if !clean(&handle.worktree_path, false)? {
            return Ok(None);
        }
        let task_head = resolve_commit(&handle.worktree_path, "HEAD")
            .ok_or_else(|| ProjectError::code("worktree_identity_mismatch"))?;
        if let Some(tip) = repair_tip
            && self.verify_target_tip(handle, tip)?.is_some()
        {
            return Ok(None);
        }
        let diff = self.delivery_diff(handle, &task_head)?;
        if resolve_commit(&handle.worktree_path, "HEAD").as_ref() != Some(&task_head)
            || !clean(&handle.worktree_path, false)?
        {
            return Ok(None);
        }
        Ok(Some(DeliverySnapshot {
            task_head,
            base_sha: handle.baseline_commit.clone(),
            diff_sha256: format!("{:x}", Sha256::digest(diff.as_bytes())),
            target_tip: repair_tip.map(str::to_owned),
        }))
    }

    pub(crate) fn delivery_diff(
        &self,
        handle: &WorktreeHandle,
        incoming: &str,
    ) -> Result<String, ProjectError> {
        if !valid_oid(&handle.baseline_commit) || !valid_oid(incoming) {
            return Err(ProjectError::code("worktree_identity_mismatch"));
        }
        safe_git(
            &handle.worktree_path,
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                "--binary",
                &handle.baseline_commit,
                incoming,
                "--",
            ],
        )
    }

    pub(crate) fn plan_merge(
        &self,
        handle: &WorktreeHandle,
        before: &str,
        reviewed_commit: &str,
    ) -> Result<Result<MergeIntent, HandoffOutcome>, ProjectError> {
        if let Some(stopped) = self.verify_target_tip(handle, before)? {
            return Ok(Err(stopped));
        }
        if !clean(&handle.worktree_path, false)? {
            return Ok(Err(stopped(
                "worktree_dirty",
                "The task worktree has local changes or an unfinished Git operation.",
            )));
        }
        let incoming = resolve_commit(&handle.worktree_path, "HEAD")
            .ok_or_else(|| ProjectError::code("worktree_identity_mismatch"))?;
        if incoming == handle.baseline_commit {
            return Ok(Err(HandoffOutcome::NothingToMerge));
        }
        if incoming != reviewed_commit {
            return Ok(Err(stopped(
                "handoff_evidence_required",
                "Review Evidence for the exact task commit is required.",
            )));
        }
        if safe_git(
            &handle.repository_root,
            &["merge-base", "--is-ancestor", &incoming, before],
        )
        .is_ok()
        {
            return Ok(Err(HandoffOutcome::NothingToMerge));
        }
        Ok(Ok(MergeIntent {
            before: before.into(),
            incoming,
        }))
    }

    pub(crate) fn merge(&self, handle: &WorktreeHandle, intent: &MergeIntent) -> HandoffOutcome {
        self.merge_with(handle, intent, || {})
    }

    fn merge_with(
        &self,
        handle: &WorktreeHandle,
        intent: &MergeIntent,
        before_abort: impl FnOnce(),
    ) -> HandoffOutcome {
        // Last observation after the durable intent was written. A changed
        // target or task must never be handed to Git as a fresh merge.
        match self.plan_merge(handle, &intent.before, &intent.incoming) {
            Ok(Ok(ref current)) if current == intent => (),
            Ok(Err(stopped)) => return stopped,
            _ => {
                return stopped(
                    "worktree_identity_mismatch",
                    "The task or target changed before merge dispatch.",
                );
            }
        }

        let result = safe_git(
            &handle.repository_root,
            &[
                "merge",
                "--no-edit",
                "--no-stat",
                "--no-gpg-sign",
                "--no-autostash",
                "--no-overwrite-ignore",
                "--no-verify-signatures",
                "-s",
                "ort",
                &intent.incoming,
            ],
        );
        if result.is_ok() {
            return self
                .observed_merge(handle, intent)
                .ok()
                .flatten()
                .map_or_else(uncertain, |commit_sha| HandoffOutcome::Merged {
                    commit_sha,
                });
        }

        let Some(git_dir) = git_path(&handle.repository_root, "--absolute-git-dir") else {
            return uncertain();
        };
        let merge_head = git_dir.join("MERGE_HEAD");
        match absent(&merge_head) {
            Ok(true) if clean_target(handle, &intent.before) == Ok(true) => {
                return stopped("git_merge_failed", "Git stopped before applying a merge.");
            }
            Ok(false) => (),
            _ => return uncertain(),
        }
        if resolve_commit(&handle.repository_root, "MERGE_HEAD").as_deref()
            != Some(&intent.incoming)
            || !target_branch(handle)
            || resolve_commit(&handle.repository_root, "HEAD").as_deref() != Some(&intent.before)
        {
            return uncertain();
        }
        before_abort();
        if safe_git(&handle.repository_root, &["merge", "--abort"]).is_err()
            || clean_target(handle, &intent.before) != Ok(true)
        {
            return uncertain();
        }
        stopped(
            "merge_conflict",
            "Git reported a conflict and the host verified that the target checkout was restored.",
        )
    }

    pub(crate) fn observed_merge(
        &self,
        handle: &WorktreeHandle,
        intent: &MergeIntent,
    ) -> Result<Option<String>, ProjectError> {
        let Some(tip) = resolve_commit(&handle.repository_root, "HEAD") else {
            return Ok(None);
        };
        if !clean_target(handle, &tip)? {
            return Ok(None);
        }
        let fast_forward = tip == intent.incoming;
        let merge_commit = !fast_forward
            && safe_git(
                &handle.repository_root,
                &["rev-list", "--parents", "-n", "1", &tip],
            )?
            .split_whitespace()
            .eq([tip.as_str(), &intent.before, &intent.incoming]);
        Ok((fast_forward || merge_commit).then_some(tip))
    }

    pub(crate) fn plan_cleanup(
        &self,
        handle: &WorktreeHandle,
        discard: bool,
    ) -> Result<Option<CleanupIntent>, ProjectError> {
        // Abandoning a result authorizes a clean teardown. Pending Git work
        // and unsaved data are kept for review using the same admission check.
        if !clean(&handle.worktree_path, true)? {
            return Ok(None);
        }
        Ok(branch_tip(handle).map(|task_head| CleanupIntent { task_head, discard }))
    }

    pub(crate) fn cleanup(
        &self,
        handle: &WorktreeHandle,
        intent: &CleanupIntent,
    ) -> Result<bool, ProjectError> {
        if branch_tip(handle).as_ref() != Some(&intent.task_head) {
            return Err(ProjectError::code("worktree_identity_mismatch"));
        }
        let missing = absent(&handle.worktree_path)?;
        let registered = registered_tree(handle)?;
        if missing && !registered {
            return Ok(true);
        }
        if !registered {
            return Err(ProjectError::code(
                "worktree_cleanup_reconciliation_required",
            ));
        }
        if !missing {
            let common = Self::canonical_common(handle)?;
            if !verify_worktree(
                &handle.worktree_path,
                &handle.repository_root,
                &common,
                &handle.branch,
                &handle.baseline_commit,
            ) || !clean(&handle.worktree_path, true)?
            {
                return Ok(false);
            }
        }
        let path = git_path_arg(&handle.worktree_path)
            .ok_or_else(|| ProjectError::code("worktree_identity_mismatch"))?;
        // Targeted remove also handles a missing checkout with intact Git
        // registration. Repository-wide prune could remove unrelated entries.
        safe_git(&handle.repository_root, &["worktree", "remove", &path])?;
        Ok(absent(&handle.worktree_path)? && !registered_tree(handle)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adr144_abort_failure_preserves_a_real_conflict_and_task_branch() {
        use crate::supervisor::isolation_tests::{commit, git, init};
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let repo = repo.path();
        let adapter = GoalWorktreeAdapter::new(home.path(), None);
        init(repo);
        let handle = adapter.prepare("abort-failure", repo, None).unwrap();
        fs::write(repo.join("file"), "target").unwrap();
        git(repo, &["add", "file"]);
        let before = commit(repo, "target");
        fs::write(handle.worktree_path.join("file"), "worker").unwrap();
        git(&handle.worktree_path, &["add", "file"]);
        let incoming = commit(&handle.worktree_path, "worker");
        let intent = adapter
            .plan_merge(&handle, &before, &incoming)
            .unwrap()
            .unwrap();
        let outcome = adapter.merge_with(&handle, &intent, || {
            assert!(repo.join(".git/MERGE_HEAD").is_file());
            fs::write(
                repo.join(".git/index.lock"),
                "simulated concurrent Git lock",
            )
            .unwrap();
        });
        assert!(matches!(
            outcome,
            HandoffOutcome::Stopped {
                reason: "handoff_reconciliation_required",
                ..
            }
        ));
        assert!(repo.join(".git/MERGE_HEAD").is_file());
        assert!(!git(repo, &["ls-files", "--unmerged"]).is_empty());
        assert!(adapter.observed_merge(&handle, &intent).unwrap().is_none());
        assert_eq!(git(&handle.worktree_path, &["rev-parse", "HEAD"]), incoming);
    }
}

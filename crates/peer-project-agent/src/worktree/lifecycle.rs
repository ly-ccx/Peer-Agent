//! Git-side observation and mutation. The supervisor owns authorization and
//! persists each operation before invoking this module.
use super::*;
pub(crate) mod targets;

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
    #[serde(default)]
    pub allow_ignored: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub force_target: Option<CleanupTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matter_target: Option<CleanupTarget>,
}

impl CleanupIntent {
    pub(crate) fn has_task_commits(&self, handle: &WorktreeHandle) -> bool {
        self.task_head != handle.baseline_commit
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CleanupTarget {
    pub plan_id: String,
    directory_identity: Option<String>,
    // Only a revalidated ADR 160 preview may authorize ignored output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ignored_digest: Option<String>,
}

fn status(path: &Path, include_ignored: bool) -> Result<bool, ProjectError> {
    let mut args = vec![
        "--no-optional-locks",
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

fn wait_absent_after_remove(path: &Path) -> Result<bool, ProjectError> {
    if !cfg!(windows) {
        return absent(path);
    }
    // On Windows NTFS, a just-removed worktree directory can briefly stay in
    // DELETE_PENDING (PermissionDenied / sharing error) until antivirus or a
    // recently exited git subprocess closes its last handle.
    for attempt in 0..40 {
        match fs::symlink_metadata(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
            Err(error)
                if attempt < 39
                    && (error.kind() == io::ErrorKind::PermissionDenied
                        || matches!(error.raw_os_error(), Some(5 | 32 | 33))) =>
            {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(_) => return Err(ProjectError::code("worktree_state_unavailable")),
            Ok(_) if attempt < 39 => {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Ok(_) => return Ok(false),
        }
    }
    absent(path)
}

fn unfinished_operation(path: &Path) -> Result<Option<&'static str>, ProjectError> {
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
            return Ok(Some(marker));
        }
    }
    Ok(None)
}

pub(super) fn metadata_idle(path: &Path) -> Result<bool, ProjectError> {
    Ok(unfinished_operation(path)?.is_none())
}

pub(super) struct DirtyWorktreeDetails {
    pub modified_count: u64,
    pub untracked_count: u64,
    pub unfinished_git_op: Option<String>,
    pub files: Vec<String>,
}

pub(super) fn dirty_details(path: &Path) -> Result<Option<DirtyWorktreeDetails>, ProjectError> {
    let operation = unfinished_operation(path)?.map(str::to_owned);
    let raw = safe_git(
        path,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ],
    )?;
    if raw.is_empty() && operation.is_none() {
        return Ok(None);
    }
    let mut modified_count = 0u64;
    let mut untracked_count = 0u64;
    let mut files = Vec::new();
    let mut rows = raw.split_terminator('\0');
    while let Some(row) = rows.next() {
        let entry_path = row.get(3..).unwrap_or_default();
        if !entry_path.is_empty() && files.len() < 256 {
            files.push(crate::redact_shell_output(entry_path));
        }
        if row.starts_with("?? ") {
            untracked_count += 1;
        } else {
            modified_count += 1;
            // A rename/copy has an extra NUL-delimited source path.
            if row
                .as_bytes()
                .iter()
                .take(2)
                .any(|b| matches!(b, b'R' | b'C'))
            {
                rows.next();
            }
        }
    }
    Ok(Some(DirtyWorktreeDetails {
        modified_count,
        untracked_count,
        unfinished_git_op: operation,
        files,
    }))
}

pub(super) fn dirty_summary(path: &Path) -> Result<Option<Value>, ProjectError> {
    let Some(details) = dirty_details(path)? else {
        return Ok(None);
    };
    Ok(Some(json!({
        "modifiedCount": details.modified_count,
        "untrackedCount": details.untracked_count,
        "unfinishedGitOp": details.unfinished_git_op,
    })))
}

fn conflict_paths(path: &Path) -> Value {
    let paths = safe_git(
        path,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--name-only",
            "--diff-filter=U",
            "-z",
            "--",
        ],
    );
    summarize_conflicts(paths)
}

fn summarize_conflicts(paths: Result<String, ProjectError>) -> Value {
    match paths {
        Ok(raw) => {
            let paths = raw
                .split_terminator('\0')
                .collect::<std::collections::BTreeSet<_>>();
            json!({"conflictFiles":paths.iter().take(20).collect::<Vec<_>>(),"conflictFilesTotal":paths.len(),"conflictFilesTruncated":paths.len()>20})
        }
        Err(_) => {
            json!({"conflictFiles":null,"conflictFilesTotal":null,"conflictFilesTruncated":null,"conflictFilesUnknown":true})
        }
    }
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
        diagnostics: Value::Null,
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

fn registered_tree(handle: &WorktreeHandle, require_exclusive: bool) -> Result<bool, ProjectError> {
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
            (true, _) => return Err(ProjectError::code("worktree_identity_mismatch")),
            (false, true) if require_exclusive => {
                return Err(ProjectError::code("worktree_identity_mismatch"));
            }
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
        if let Some(summary) = dirty_summary(&handle.repository_root)? {
            return Ok(Some(HandoffOutcome::Stopped {
                reason: "target_workspace_dirty",
                detail: "The target checkout has local changes or an unfinished Git operation."
                    .into(),
                diagnostics: json!({"dirtySummary":summary}),
            }));
        }
        Ok(None)
    }

    pub(crate) fn worktree_is_clean(&self, handle: &WorktreeHandle) -> Result<bool, ProjectError> {
        clean(&handle.worktree_path, false)
    }

    pub(crate) fn target_has_unfinished_git_operation(
        &self,
        handle: &WorktreeHandle,
    ) -> Result<bool, ProjectError> {
        let target = &handle.repository_root;
        Ok(!metadata_idle(target)? || !safe_git(target, &["ls-files", "--unmerged"])?.is_empty())
    }

    pub(crate) fn target_tip_for_repair(
        &self,
        handle: &WorktreeHandle,
    ) -> Result<String, ProjectError> {
        let tip = resolve_commit(&handle.repository_root, "HEAD")
            .ok_or_else(|| ProjectError::code("target_tip_changed"))?;
        if let Some(HandoffOutcome::Stopped { reason, detail, .. }) =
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

    pub(crate) fn preflight_worktree_merge_state(
        &self,
        handle: &WorktreeHandle,
    ) -> Result<Option<HandoffOutcome>, ProjectError> {
        if !clean(&handle.worktree_path, false)? {
            let diagnostics = match dirty_details(&handle.worktree_path)? {
                Some(details) => json!({
                    "dirtyCount": details.modified_count,
                    "untrackedCount": details.untracked_count,
                    "unfinishedGitOp": details.unfinished_git_op,
                    "uncommittedFiles": details.files.iter().take(50).collect::<Vec<_>>(),
                    "uncommittedFilesTotal": details.files.len(),
                    "uncommittedFilesTruncated": details.files.len() > 50,
                }),
                None => Value::Null,
            };
            return Ok(Some(HandoffOutcome::Stopped {
                reason: "worktree_dirty",
                detail: "The task worktree has local changes or an unfinished Git operation."
                    .to_owned(),
                diagnostics,
            }));
        }
        let incoming = resolve_commit(&handle.worktree_path, "HEAD")
            .ok_or_else(|| ProjectError::code("worktree_identity_mismatch"))?;
        if incoming == handle.baseline_commit {
            return Ok(Some(HandoffOutcome::NothingToMerge));
        }
        Ok(None)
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
            let diagnostics = match dirty_details(&handle.worktree_path)? {
                Some(details) => json!({
                    "dirtyCount": details.modified_count,
                    "untrackedCount": details.untracked_count,
                    "unfinishedGitOp": details.unfinished_git_op,
                    "uncommittedFiles": details.files.iter().take(50).collect::<Vec<_>>(),
                    "uncommittedFilesTotal": details.files.len(),
                    "uncommittedFilesTruncated": details.files.len() > 50,
                }),
                None => Value::Null,
            };
            return Ok(Err(HandoffOutcome::Stopped {
                reason: "worktree_dirty",
                detail: "The task worktree has local changes or an unfinished Git operation."
                    .to_owned(),
                diagnostics,
            }));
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
        let diagnostics = conflict_paths(&handle.repository_root);
        before_abort();
        if safe_git(&handle.repository_root, &["merge", "--abort"]).is_err()
            || clean_target(handle, &intent.before) != Ok(true)
        {
            return HandoffOutcome::Stopped {
                reason: "handoff_reconciliation_required",
                detail: "The host could not verify restoration after abort.".into(),
                diagnostics,
            };
        }
        if diagnostics["conflictFilesTotal"] == 0 {
            return stopped("git_merge_failed", "Git did not report any unmerged files.");
        }
        HandoffOutcome::Stopped {
            reason:"merge_conflict",
            detail:"Git reported a conflict and the host verified that the target checkout was restored.".into(),
            diagnostics,
        }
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
        Ok(branch_tip(handle).map(|task_head| CleanupIntent {
            task_head,
            allow_ignored: false,
            discard,
            force_target: None,
            matter_target: None,
        }))
    }

    pub(crate) fn check_matter_cleanup_path(
        &self,
        handle: &WorktreeHandle,
        plan_id: &str,
    ) -> Result<(), ProjectError> {
        let rejected = || ProjectError::code("UNSAFE_WORKTREE_PATH");
        let home = self.data_home.canonicalize().map_err(|_| rejected())?;
        let expected = self.worktree_dir(plan_id);
        let relative = expected
            .strip_prefix(&self.data_home)
            .map_err(|_| rejected())?;
        let tree = home.join(relative);
        let repository = handle
            .repository_root
            .canonicalize()
            .map_err(|_| rejected())?;
        let workspace = handle
            .workspace_path
            .canonicalize()
            .map_err(|_| rejected())?;
        if tree != handle.worktree_path
            || repository.starts_with(&tree)
            || workspace.starts_with(&tree)
            || !handle
                .branch
                .starts_with(&format!("{}/task/", self.branch_prefix))
            || handle.branch == handle.target_branch
        {
            return Err(rejected());
        }
        let mut path = home;
        for component in relative.components() {
            path.push(component);
            if absent(&path)? {
                return Ok(());
            }
            if !fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir())
                || path.canonicalize().ok().as_ref() != Some(&path)
            {
                return Err(rejected());
            }
        }
        Ok(())
    }

    pub(crate) fn check_owner_residue(
        &self,
        h: &WorktreeHandle,
        id: &str,
    ) -> Result<(), ProjectError> {
        self.check_matter_cleanup_path(h, id)?;
        // Reject nested repositories, symlinks and registrations which now
        // name a different branch. A damaged linked-worktree file is allowed.
        let marker = h.worktree_path.join(".git");
        if !h.branch.ends_with(&format!("-{}", task_branch_suffix(id)))
            || (!absent(&marker)? && !fs::symlink_metadata(&marker).is_ok_and(|m| m.is_file()))
        {
            return Err(ProjectError::code("UNSAFE_WORKTREE_PATH"));
        }
        registered_tree(h, true)?;
        Ok(())
    }
    pub(crate) fn owner_residue_intent(
        &self,
        h: &WorktreeHandle,
        id: &str,
        identity: Option<&str>,
    ) -> Result<CleanupIntent, ProjectError> {
        self.check_owner_residue(h, id)?;
        if identity.is_none()
            || peer_store::matter::matter_directory_identity(&h.worktree_path).as_deref()
                != identity
        {
            return Err(ProjectError::code("UNSAFE_WORKTREE_PATH"));
        }
        let target = CleanupTarget {
            plan_id: id.into(),
            directory_identity: identity.map(str::to_owned),
            ignored_digest: None,
        };
        Ok(CleanupIntent {
            task_head: recovery::branch_tip(&h.repository_root, &h.branch)?
                .unwrap_or_else(|| h.baseline_commit.clone()),
            discard: true,
            allow_ignored: false,
            force_target: Some(target.clone()),
            matter_target: Some(target),
        })
    }
    pub(crate) fn remove_owner_residue(
        &self,
        h: &WorktreeHandle,
        intent: &CleanupIntent,
    ) -> Result<bool, ProjectError> {
        let target = intent
            .force_target
            .as_ref()
            .ok_or_else(|| ProjectError::code("UNSAFE_WORKTREE_PATH"))?;
        if !absent(&h.worktree_path)? {
            self.check_owner_residue(h, &target.plan_id)?;
            if target.directory_identity.is_none()
                || peer_store::matter::matter_directory_identity(&h.worktree_path)
                    != target.directory_identity
            {
                return Err(ProjectError::code("UNSAFE_WORKTREE_PATH"));
            }
            fs::remove_dir_all(&h.worktree_path)
                .map_err(|_| ProjectError::code("worktree_remove_failed"))?;
        }
        // Only prune this registration. A repository-wide prune may erase
        // other disconnected worktrees whose owner never consented.
        self.cleanup(h, intent)
    }

    pub(crate) fn plan_matter_cleanup(
        &self,
        handle: &WorktreeHandle,
        plan_id: &str,
        retire_branch: Option<bool>,
        recorded_identity: Option<&str>,
        previous_tip: Option<&str>,
        ignored_digest: Option<String>,
    ) -> Result<CleanupIntent, ProjectError> {
        let force = retire_branch == Some(true);
        self.check_matter_cleanup_path(handle, plan_id)?;
        let missing = absent(&handle.worktree_path)?;
        let common = Self::canonical_common(handle)?;
        let directory_identity =
            peer_store::matter::matter_directory_identity(&handle.worktree_path);
        if !missing {
            if registered_tree(handle, true)? {
                if !verify_handle_for_cleanup(handle, &common) {
                    return Err(ProjectError::code("UNSAFE_WORKTREE_PATH"));
                }
            } else if force
                && recorded_identity.is_some()
                && directory_identity.as_deref() == recorded_identity
            {
                check_orphaned_worktree(handle, &common)?;
            } else {
                return Err(ProjectError::code("UNSAFE_WORKTREE_PATH"));
            }
            if !force && !clean(&handle.worktree_path, ignored_digest.is_none())? {
                return Err(ProjectError::code("worktree_cleanup_dirty"));
            }
        }
        let current_tip = recovery::branch_tip(&handle.repository_root, &handle.branch)?;
        let task_head = if let Some(tip) = previous_tip {
            if !missing || !valid_oid(tip) {
                return Err(ProjectError::code("UNSAFE_WORKTREE_PATH"));
            }
            tip.to_owned()
        } else if let Some(tip) = current_tip {
            tip
        } else if missing {
            handle.baseline_commit.clone()
        } else {
            return Err(ProjectError::code("worktree_identity_mismatch"));
        };
        let target = CleanupTarget {
            plan_id: plan_id.to_owned(),
            directory_identity,
            ignored_digest,
        };
        Ok(CleanupIntent {
            task_head,
            allow_ignored: false,
            discard: true,
            force_target: force.then(|| target.clone()),
            matter_target: retire_branch.map(|_| target),
        })
    }

    pub(crate) fn cleanup_matter_branch(
        &self,
        handle: &WorktreeHandle,
        binding: &Value,
        intent: &CleanupIntent,
        plan_id: &str,
    ) -> Result<Option<&'static str>, ProjectError> {
        let branch = &handle.branch;
        let reference = format!("refs/heads/{branch}");
        let prefix = format!("{}/task/", self.branch_prefix);
        let suffix = task_branch_suffix(plan_id);
        let owned = branch
            .strip_prefix(&prefix)
            .and_then(|name| name.rsplit_once('-'))
            .is_some_and(|(slug, id)| {
                id == suffix
                    && !slug.is_empty()
                    && slug.len() <= 48
                    && !slug.starts_with('-')
                    && slug
                        .bytes()
                        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'-'))
            })
            && binding["taskBranch"] == branch.as_str()
            && binding["baseSha"] == handle.baseline_commit.as_str()
            && binding["repoKey"].is_string()
            && binding["repoRoot"] == binding["targetWorkspacePath"]
            && branch != &handle.target_branch
            && safe_git(&handle.repository_root, &["check-ref-format", &reference]).is_ok();
        if !owned {
            return Ok(Some("not_managed_branch"));
        }
        self.check_matter_cleanup_path(handle, plan_id)?;
        if !absent(&handle.worktree_path)? || registered_tree(handle, false)? {
            return Err(ProjectError::code("worktree_identity_mismatch"));
        }
        let repo = &handle.repository_root;
        let Some(tip) = recovery::branch_tip(repo, branch)? else {
            return Ok(Some("branch_already_absent"));
        };
        let list = safe_git(repo, &["worktree", "list", "--porcelain", "-z"])?;
        let branch_line = format!("branch {reference}");
        if list.split('\0').any(|line| line == branch_line) {
            return Ok(Some("branch_checked_out"));
        }
        if tip != intent.task_head
            || safe_git(repo, &["rev-parse", "--symbolic-full-name", &reference]).as_ref()
                != Ok(&reference)
            || !valid_oid(&handle.baseline_commit)
            || safe_git(
                repo,
                &["merge-base", "--is-ancestor", &handle.baseline_commit, &tip],
            )
            .is_err()
        {
            return Ok(Some("branch_identity_mismatch"));
        }
        if intent.has_task_commits(handle) && intent.force_target.is_none() {
            return Ok(Some("branch_has_commits"));
        }
        // Git rechecks all checkouts, including those with a rebase in progress.
        // The task's frozen baseline, not the current target HEAD, defines
        // whether deleting the ref would discard any task commits.
        safe_git(repo, &["branch", "-D", "--", branch])?;
        Ok(None)
    }

    pub(crate) fn cleanup(
        &self,
        handle: &WorktreeHandle,
        intent: &CleanupIntent,
    ) -> Result<bool, ProjectError> {
        let missing = absent(&handle.worktree_path)?;
        if let Some(target) = intent
            .matter_target
            .as_ref()
            .or(intent.force_target.as_ref())
        {
            self.check_matter_cleanup_path(handle, &target.plan_id)?;
            if !missing
                && (target.directory_identity.is_none()
                    || peer_store::matter::matter_directory_identity(&handle.worktree_path)
                        != target.directory_identity)
            {
                return Err(ProjectError::code("UNSAFE_WORKTREE_PATH"));
            }
        }
        let require_exclusive = !missing || intent.matter_target.is_none();
        let registered = registered_tree(handle, require_exclusive)?;
        if missing && !registered {
            return Ok(true);
        }
        if !(missing && intent.matter_target.is_some())
            && branch_tip(handle).as_ref() != Some(&intent.task_head)
        {
            return Err(ProjectError::code("worktree_identity_mismatch"));
        }
        let force = intent.force_target.is_some();
        let common = Self::canonical_common(handle)?;
        if !registered {
            if !force || intent.matter_target.is_none() {
                return Err(ProjectError::code(
                    "worktree_cleanup_reconciliation_required",
                ));
            }
            check_orphaned_worktree(handle, &common)?;
            fs::remove_dir_all(&handle.worktree_path)
                .map_err(|_| ProjectError::code("worktree_remove_failed"))?;
            // A successful return verifies removal before any branch cleanup.
            return Ok(absent(&handle.worktree_path)? && !registered_tree(handle, false)?);
        }
        if !missing
            && (!verify_handle_for_cleanup(handle, &common)
                || !force && !clean(&handle.worktree_path, !intent.allow_ignored)?)
        {
            return Ok(false);
        }
        let path = git_path_arg(&handle.worktree_path)
            .ok_or_else(|| ProjectError::code("worktree_identity_mismatch"))?;
        let expected_ignored_digest = intent
            .matter_target
            .as_ref()
            .or(intent.force_target.as_ref())
            .and_then(|target| target.ignored_digest.as_deref());
        if !missing
            && let Some(expected) = expected_ignored_digest
            && workbench::ignored_output(&handle.worktree_path)?.1 != expected
        {
            return Ok(false);
        }
        // Targeted remove also handles a missing checkout with intact Git
        // registration. Repository-wide prune could remove unrelated entries.
        let mut args = vec!["worktree", "remove"];
        if force {
            args.push("--force");
        }
        args.extend(["--", &path]);
        let max_attempts = if cfg!(windows) { 6 } else { 1 };
        let mut remove_err = None;
        for attempt in 0..max_attempts {
            match safe_git(&handle.repository_root, &args) {
                Ok(_) => {
                    remove_err = None;
                    break;
                }
                Err(err) => {
                    remove_err = Some(err);
                    if attempt + 1 >= max_attempts {
                        break;
                    }
                    // On Windows, antivirus or recently exited git subprocesses can
                    // transiently lock a worktree entry. Re-verify identity, cleanliness,
                    // and ignored-file digest before retrying the exact same command.
                    let still_registered =
                        registered_tree(handle, require_exclusive).unwrap_or(false);
                    if !still_registered {
                        remove_err = None;
                        break;
                    }
                    let still_missing = absent(&handle.worktree_path).unwrap_or(false);
                    if !still_missing {
                        let still_clean = verify_handle_for_cleanup(handle, &common)
                            && (force
                                || clean(&handle.worktree_path, !intent.allow_ignored) == Ok(true))
                            && expected_ignored_digest.is_none_or(|expected| {
                                workbench::ignored_output(&handle.worktree_path)
                                    .is_ok_and(|(_, digest)| digest == expected)
                            });
                        if !still_clean {
                            break;
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
        }
        if let Some(err) = remove_err {
            return Err(err);
        }
        Ok(wait_absent_after_remove(&handle.worktree_path)?
            && !registered_tree(handle, require_exclusive)?)
    }

    /// Atomically stages a git-ignored top-level `target/` build directory out of a
    /// managed worktree into its sibling plan directory so callers can release locks
    /// before running `fs::remove_dir_all`. Never follows symlinks or touches tracked
    /// or non-ignored untracked files.
    pub(crate) fn stage_ignored_target_reclamation(
        &self,
        handle: &WorktreeHandle,
        plan_id: &str,
    ) -> Result<Option<PathBuf>, ProjectError> {
        self.check_matter_cleanup_path(handle, plan_id)?;
        if absent(&handle.worktree_path)? {
            return Ok(None);
        }
        let common = Self::canonical_common(handle)?;
        if !registered_tree(handle, true)?
            || !verify_handle_for_cleanup(handle, &common)
            || !metadata_idle(&handle.worktree_path)?
        {
            return Ok(None);
        }
        let root = handle
            .worktree_path
            .canonicalize()
            .map_err(|_| ProjectError::code("worktree_state_unavailable"))?;
        let target = root.join("target");
        match fs::symlink_metadata(&target) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(ProjectError::code("worktree_state_unavailable")),
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => return Ok(None),
            Ok(_) => {}
        }
        let canon_target = target
            .canonicalize()
            .map_err(|_| ProjectError::code("UNSAFE_WORKTREE_PATH"))?;
        if canon_target != root.join("target")
            || !canon_target.starts_with(&root)
            || canon_target.parent() != Some(root.as_path())
        {
            return Err(ProjectError::code("UNSAFE_WORKTREE_PATH"));
        }
        let ignored =
            git_output(&root, &["check-ignore", "-q", "--", "target"]).map_err(git_io_error)?;
        if ignored.status.code() != Some(0) {
            return Ok(None);
        }
        if !local_checkout_git(&root, &["ls-files", "-z", "--", "target"])?.is_empty() {
            return Ok(None);
        }
        if !local_checkout_git(
            &root,
            &[
                "ls-files",
                "--others",
                "--exclude-standard",
                "-z",
                "--",
                "target",
            ],
        )?
        .is_empty()
        {
            return Ok(None);
        }
        let final_meta = fs::symlink_metadata(&target)
            .map_err(|_| ProjectError::code("worktree_state_unavailable"))?;
        if final_meta.file_type().is_symlink() || !final_meta.is_dir() {
            return Ok(None);
        }
        let worktrees_root = self
            .worktrees_root
            .canonicalize()
            .map_err(|_| ProjectError::code("UNSAFE_WORKTREE_PATH"))?;
        let parent = root
            .parent()
            .ok_or_else(|| ProjectError::code("UNSAFE_WORKTREE_PATH"))?;
        let canon_parent = parent
            .canonicalize()
            .map_err(|_| ProjectError::code("UNSAFE_WORKTREE_PATH"))?;
        if canon_parent != parent
            || !canon_parent.starts_with(&worktrees_root)
            || canon_parent == worktrees_root
        {
            return Err(ProjectError::code("UNSAFE_WORKTREE_PATH"));
        }
        let staging = canon_parent.join(format!(".gc-target-{}", uuid::Uuid::new_v4()));
        fs::rename(&canon_target, &staging)
            .map_err(|_| ProjectError::code("worktree_remove_failed"))?;
        Ok(Some(staging))
    }

    pub(crate) fn cleanup_staged_gc_targets(&self, plan_id: &str) {
        let Ok(worktrees_root) = self.worktrees_root.canonicalize() else {
            return;
        };
        let expected = self.worktree_dir(plan_id);
        let Some(plan_dir) = expected.parent() else {
            return;
        };
        let Ok(meta) = fs::symlink_metadata(plan_dir) else {
            return;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return;
        }
        let Ok(canon_plan_dir) = plan_dir.canonicalize() else {
            return;
        };
        if !canon_plan_dir.starts_with(&worktrees_root) || canon_plan_dir == worktrees_root {
            return;
        }
        let Ok(entries) = fs::read_dir(&canon_plan_dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if !name.to_string_lossy().starts_with(".gc-target-") {
                continue;
            }
            let path = entry.path();
            if let Ok(entry_meta) = fs::symlink_metadata(&path)
                && !entry_meta.file_type().is_symlink()
                && entry_meta.is_dir()
                && path
                    .canonicalize()
                    .ok()
                    .is_some_and(|canon| canon.parent() == Some(canon_plan_dir.as_path()))
            {
                let _ = fs::remove_dir_all(&path);
            }
        }
    }
}

fn verify_handle_for_cleanup(handle: &WorktreeHandle, common: &Path) -> bool {
    verify_worktree(
        &handle.worktree_path,
        &handle.repository_root,
        common,
        &handle.branch,
        &handle.baseline_commit,
    )
}

fn check_orphaned_worktree(handle: &WorktreeHandle, common: &Path) -> Result<(), ProjectError> {
    let rejected = || ProjectError::code("UNSAFE_WORKTREE_PATH");
    let marker = handle.worktree_path.join(".git");
    if !fs::symlink_metadata(&marker).is_ok_and(|meta| meta.is_file() && meta.len() <= 8192) {
        return Err(rejected());
    }
    let content = fs::read_to_string(&marker).map_err(|_| rejected())?;
    let gitdir = content
        .trim()
        .strip_prefix("gitdir: ")
        .map(Path::new)
        .ok_or_else(rejected)?;
    let registrations = common.join("worktrees");
    // Git writes ordinary drive paths while our canonical roots use the
    // verbatim Windows prefix. Compare the same lexical spelling as Git,
    // without following a symlink or accepting an unrelated registration.
    let expected = git_path_arg(&registrations).ok_or_else(rejected)?;
    if gitdir.parent() != Some(Path::new(expected.as_ref())) || !absent(gitdir)? {
        return Err(rejected());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handoff_paths_are_sorted_unique_bounded_and_unavailable_is_not_empty() {
        let raw = (0..24)
            .rev()
            .chain([0, 4])
            .map(|n| format!("src/file {n:02}\0"))
            .collect::<String>();
        let summary = summarize_conflicts(Ok(raw));
        assert_eq!(summary["conflictFilesTotal"], 24);
        assert_eq!(summary["conflictFilesTruncated"], true);
        assert_eq!(summary["conflictFiles"].as_array().unwrap().len(), 20);
        assert_eq!(summary["conflictFiles"][0], "src/file 00");
        assert_eq!(summary["conflictFiles"][19], "src/file 19");
        let unknown = summarize_conflicts(Err(ProjectError::code("GIT_ERROR")));
        assert!(unknown["conflictFiles"].is_null());
        assert_eq!(unknown["conflictFilesUnknown"], true);
    }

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

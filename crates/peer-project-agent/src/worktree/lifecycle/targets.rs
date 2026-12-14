//! Read-only delivery observations and explicitly scoped Git destinations.
use super::*;

pub(crate) fn expected_branch(reference: &str) -> Option<&str> {
    let name = reference
        .strip_prefix("refs/heads/")
        .or_else(|| {
            reference
                .strip_prefix("refs/remotes/")
                .and_then(|s| s.split_once('/').map(|(_, b)| b))
        })
        .or_else(|| reference.strip_prefix("origin/"))
        .unwrap_or(reference);
    (safe_base_ref(name)
        && name != "HEAD"
        && !name.starts_with("refs/")
        && !valid_oid(name)
        && !(name.len() >= 7 && name.bytes().all(|b| b.is_ascii_hexdigit())))
    .then_some(name)
}

fn remote_ref(reference: &str) -> Option<String> {
    if reference.starts_with("refs/remotes/") {
        Some(reference.into())
    } else {
        reference
            .starts_with("origin/")
            .then(|| format!("refs/remotes/{reference}"))
    }
}

pub(crate) fn base_tip(repo: &Path, name: &str) -> Option<String> {
    resolve_commit(repo, &format!("refs/heads/{name}"))
}

pub(crate) fn resolve_base_tip(repo: &Path, name: &str, reference: &str) -> Option<String> {
    base_tip(repo, name).or_else(|| remote_ref(reference).and_then(|r| resolve_commit(repo, &r)))
}

fn landed(repo: &Path, binding: &Value, target: Option<&str>) -> Option<Value> {
    let base = binding["baseCommit"]
        .as_str()
        .or_else(|| binding["baselineCommit"].as_str())?;
    let reference = binding["baseRef"].as_str()?;
    let head = base_tip(repo, binding["branch"].as_str()?)?;
    if !valid_oid(base)
        || head == base
        || safe_git(repo, &["rev-list", "-1", &format!("{base}..{head}")])
            .ok()?
            .is_empty()
    {
        return None;
    }
    let mut seen = std::collections::HashSet::new();
    for (name, full) in [
        (
            Some(reference),
            remote_ref(reference).unwrap_or_else(|| reference.to_owned()),
        ),
        (
            expected_branch(reference),
            format!(
                "refs/heads/{}",
                expected_branch(reference).unwrap_or_default()
            ),
        ),
        (target, format!("refs/heads/{}", target.unwrap_or_default())),
    ] {
        let Some(name) = name else { continue };
        if name == "HEAD" || binding["branch"] == name || !safe_base_ref(name) {
            continue;
        }
        let Some(tip) = resolve_commit(repo, &full) else {
            continue;
        };
        if !seen.insert(tip.clone()) {
            continue;
        }
        let kind = if safe_git(repo, &["merge-base", "--is-ancestor", &head, &tip]).is_ok() {
            "ancestor"
        } else if safe_git(repo, &["cherry", &tip, &head, base])
            .is_ok_and(|out| !out.is_empty() && out.lines().all(|line| line.starts_with("- ")))
        {
            "patch_equivalent"
        } else {
            continue;
        };
        return Some(json!({"ref":name,"commit":tip,"matchKind":kind}));
    }
    None
}

fn checked_out(repo: &Path, name: &str) -> Result<Option<PathBuf>, ProjectError> {
    let list = safe_git(repo, &["worktree", "list", "--porcelain", "-z"])?;
    let line = format!("branch refs/heads/{name}");
    let mut found = None;
    for record in list.split("\0\0") {
        let mut fields = record.split('\0');
        let path = fields.next().and_then(|s| s.strip_prefix("worktree "));
        if fields.any(|s| s == line) {
            if found.is_some() {
                return Err(ProjectError::code("worktree_resource_busy"));
            }
            found = Some(
                path.and_then(|p| Path::new(p).canonicalize().ok())
                    .ok_or_else(|| ProjectError::code("worktree_state_unavailable"))?,
            );
        }
    }
    Ok(found)
}

pub(crate) fn diagnose(binding: &Value, snapshot: &mut Value) {
    let Some(repo) = binding["targetWorkspacePath"].as_str().map(Path::new) else {
        return;
    };
    let Ok(branch) = current_branch(repo) else {
        return;
    };
    let reference = binding["baseRef"].as_str().unwrap_or_default();
    let base = expected_branch(reference);
    let hit = landed(repo, binding, branch.as_deref());
    let mismatch = base.is_some() && base != branch.as_deref();
    let conflict = crate::is_handoff_conflict(snapshot);
    if !conflict || hit.is_some() {
        snapshot["targetBranch"] = json!(branch);
        snapshot["targetTip"] = json!(resolve_commit(repo, "HEAD"));
    }
    snapshot["alreadyLandedOn"] = json!(hit);
    snapshot["branchMismatch"] = json!(mismatch);
    snapshot["expectedBaseBranch"] = json!(base);
    snapshot["canMergeToBaseBranch"] = json!(false);
    snapshot["baseWorktreePath"] = Value::Null;
    let mut blocked = None;
    if let Some(name) = base {
        let tip = resolve_base_tip(repo, name, reference);
        snapshot["baseBranchTip"] = json!(tip);
        if tip.is_none()
            || binding["branch"] == name
            || safe_git(repo, &["check-ref-format", &format!("refs/heads/{name}")]).is_err()
        {
            blocked = Some("base_branch_missing");
        } else {
            match checked_out(repo, name) {
                Ok(None) => (),
                Ok(Some(path)) => {
                    if path != repo {
                        // A checked out branch cannot be attached to a separate merge worktree.
                        blocked = Some(if clean(&path, false) == Ok(true) {
                            "worktree_resource_busy"
                        } else {
                            "base_branch_checked_out_dirty"
                        });
                        snapshot["baseWorktreePath"] = json!(path);
                    }
                }
                Err(_) => blocked = Some("worktree_resource_busy"),
            }
        }
        snapshot["canMergeToBaseBranch"] = json!(blocked.is_none());
    }
    if let Ok(summary) = dirty_summary(repo) {
        snapshot["dirtySummary"] = json!(summary);
        if let Some(mut summary) = summary {
            if !mismatch {
                snapshot["canMergeToBaseBranch"] = json!(false);
            }
            summary["trackedModified"] = summary["modifiedCount"].clone();
            summary["untrackedFiles"] = summary["untrackedCount"].clone();
            snapshot["dirtySummary"] = summary;
        }
    }
    let reason = if hit.is_some() {
        Some("already_landed")
    } else if conflict {
        None
    } else if mismatch {
        Some(blocked.unwrap_or("target_branch_mismatch"))
    } else if snapshot["dirtySummary"].is_object() {
        Some("target_workspace_dirty")
    } else if snapshot["status"] == "already_landed"
        || matches!(
            snapshot["stoppedReason"].as_str(),
            Some(
                "target_branch_mismatch" | "base_branch_checked_out_dirty" | "base_branch_missing"
            )
        )
    {
        Some("handoff_confirmation_required")
    } else {
        None
    };
    if let Some(reason) = reason {
        snapshot["status"] = json!(if hit.is_some() {
            "already_landed"
        } else {
            "stopped"
        });
        snapshot["reason"] = json!(reason);
        snapshot["stoppedReason"] = json!(reason);
        if hit.is_some()
            && let Some(obj) = snapshot.as_object_mut()
        {
            for key in [
                "conflictFiles",
                "conflictFilesTotal",
                "conflictFilesTruncated",
                "conflictFilesUnknown",
            ] {
                obj.remove(key);
            }
        }
    }
}

struct TemporaryCheckout<'a> {
    repo: &'a Path,
    path: &'a str,
    active: bool,
}
impl TemporaryCheckout<'_> {
    fn remove(&mut self) -> bool {
        if safe_git(
            self.repo,
            &["worktree", "remove", "--force", "--", self.path],
        )
        .is_ok()
        {
            self.active = false
        }
        !self.active
    }
}
impl Drop for TemporaryCheckout<'_> {
    fn drop(&mut self) {
        if self.active {
            self.remove();
        }
    }
}

impl GoalWorktreeAdapter {
    pub(crate) fn merge_base(
        &self,
        handle: &WorktreeHandle,
        reference: &str,
        merge: &MergeIntent,
        path: &Path,
    ) -> HandoffOutcome {
        let repo = &handle.repository_root;
        let Some(branch) = expected_branch(reference) else {
            return stopped("base_branch_missing", "No local base branch.");
        };
        let Some(arg) = git_path_arg(path) else {
            return stopped("git_merge_failed", "Invalid temporary path.");
        };
        if checked_out(repo, branch) != Ok(None)
            || branch == handle.branch
            || !absent(path).unwrap_or(false)
        {
            return stopped("worktree_resource_busy", "The base branch is in use.");
        }
        let remote = remote_ref(reference);
        let add = if let Some(tip) = base_tip(repo, branch) {
            if tip != merge.before {
                return stopped("target_tip_changed", "The base branch changed.");
            }
            safe_git(repo, &["worktree", "add", "--", &arg, branch])
        } else if let Some(remote) = remote
            && resolve_commit(repo, &remote).as_ref() == Some(&merge.before)
        {
            safe_git(
                repo,
                &[
                    "worktree", "add", "--track", "-b", branch, "--", &arg, &remote,
                ],
            )
        } else {
            return stopped("base_branch_missing", "The base branch is unavailable.");
        };
        if add.is_err() {
            return stopped(
                "git_merge_failed",
                "Could not prepare the temporary checkout.",
            );
        }
        let mut guard = TemporaryCheckout {
            repo,
            path: &arg,
            active: true,
        };
        let isolated = WorktreeHandle {
            repository_root: path.to_owned(),
            target_branch: branch.into(),
            ..handle.clone()
        };
        let outcome = self.merge(&isolated, merge);
        if guard.remove() { outcome } else { uncertain() }
    }
}

fn compare_url(remote: &str, base: &str, branch: &str) -> Option<String> {
    let repo = remote
        .strip_prefix("git@")
        .and_then(|s| s.split_once(':'))
        .or_else(|| {
            remote
                .strip_prefix("https://")
                .or_else(|| remote.strip_prefix("ssh://git@"))?
                .split_once('/')
        })?;
    let (host, path) = repo;
    let path = path.trim_end_matches('/').trim_end_matches(".git");
    if path.split('/').count() < 2
        || path.split('/').any(|part| {
            matches!(part, "" | "." | "..")
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
        })
    {
        return None;
    }
    let encode = |s: &str| url::form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>();
    let (from, to) = (encode(branch), encode(base));
    match host {
        "github.com" => Some(format!(
            "https://github.com/{path}/compare/{to}...{from}?expand=1"
        )),
        "gitlab.com" => Some(format!(
            "https://gitlab.com/{path}/-/merge_requests/new?merge_request[source_branch]={from}&merge_request[target_branch]={to}"
        )),
        _ => None,
    }
}

pub(crate) fn publish(
    handle: &WorktreeHandle,
    plan_id: &str,
    head: &str,
    base: Option<&str>,
) -> Result<Value, ProjectError> {
    let repo = &handle.worktree_path;
    let branch = &handle.branch;
    if !branch
        .strip_prefix("PeerAgent/task/")
        .is_some_and(|suffix| {
            !suffix.contains('/') && suffix.ends_with(&format!("-{}", task_branch_suffix(plan_id)))
        })
        || base_tip(repo, branch).as_deref() != Some(head)
        || !clean(repo, false)?
    {
        return Err(ProjectError::code("worktree_identity_mismatch"));
    }
    let remote = safe_git(repo, &["remote", "get-url", "--push", "--all", "origin"])
        .map_err(|_| ProjectError::code("publish_remote_missing"))?;
    if remote.lines().count() != 1 || remote.starts_with('-') {
        return Err(ProjectError::code("publish_remote_missing"));
    }
    let reference = format!("refs/heads/{branch}");
    let args = [
        "-c",
        "remote.origin.mirror=false",
        "-c",
        "push.followTags=false",
        "-c",
        "push.recurseSubmodules=no",
        "push",
        "--no-force",
        "--no-follow-tags",
        "--recurse-submodules=no",
        "-u",
        "origin",
        &format!("{reference}:{reference}"),
    ];
    git_output_with_environment(
        repo,
        &args,
        GitEnvironment {
            publish: true,
            ..Default::default()
        },
    )
    .map_err(git_io_error)
    .and_then(git_result)
    .map_err(|_| ProjectError::code("publish_push_failed"))?;
    Ok(
        json!({"status":"published_branch","publishedRemote":"origin","publishedBranch":branch,"publishedCommit":head,"compareUrl":base.and_then(|b|compare_url(&remote,b,branch)),"updatedAt":now_iso()}),
    )
}

#[test]
fn adr160_publish_rejects_non_task_branch_before_git() {
    let handle = WorktreeHandle {
        workspace_path: Default::default(),
        worktree_path: Default::default(),
        repository_root: Default::default(),
        branch: format!("feature/other-{}", task_branch_suffix("task")),
        target_branch: "main".into(),
        baseline_commit: "tip".into(),
    };
    assert_eq!(
        publish(&handle, "task", "tip", None).unwrap_err().code,
        "worktree_identity_mismatch"
    );
}

#[test]
fn compare_links_are_host_limited_and_encoded() {
    assert_eq!(
        compare_url(
            "git@github.com:owner/repo.git",
            "rc/55",
            "PeerAgent/task/12"
        )
        .as_deref(),
        Some("https://github.com/owner/repo/compare/rc%2F55...PeerAgent%2Ftask%2F12?expand=1")
    );
    assert!(compare_url("https://example.org/o/r", "main", "topic").is_none());
    assert_eq!(expected_branch("refs/remotes/origin/main"), Some("main"));
    assert_eq!(expected_branch("refs/heads/a/b"), Some("a/b"));
    assert_eq!(expected_branch(&"a".repeat(40)), None);
}

pub(crate) fn verified_merge_tip(repo: &Path, tip: &str, intent: &MergeIntent) -> bool {
    tip == intent.incoming
        || safe_git(repo, &["rev-list", "--parents", "-n", "1", tip]).is_ok_and(|row| {
            row.split_whitespace()
                .eq([tip, &intent.before, &intent.incoming])
        })
}

impl GoalWorktreeAdapter {
    pub(crate) fn external_cleanup(
        &self,
        handle: &WorktreeHandle,
    ) -> Result<CleanupIntent, ProjectError> {
        Ok(CleanupIntent {
            task_head: branch_tip(handle)
                .ok_or_else(|| ProjectError::code("worktree_identity_mismatch"))?,
            discard: false,
            allow_ignored: true,
            force_target: None,
            matter_target: None,
        })
    }
}

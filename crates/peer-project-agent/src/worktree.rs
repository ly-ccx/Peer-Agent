//! Git worktree and task-branch isolation adapter for parallel delegated write sessions.
//!
//! Matches `packages/runtime-node/src/project-agent/goal-worktree-adapter.mjs` (ADR 68, ADR 79, ADR 80):
//! - Stores isolated worktrees under `<data_home>/goal-plans/worktrees/<planId>/`.
//! - Binds target branch to live workspace HEAD at spawn time (ADR 79).
//! - Never force-merges dirty workspaces or pushes to remotes automatically.

use crate::ProjectError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::{Command, Output},
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeHandle {
    pub workspace_path: PathBuf,
    pub worktree_path: PathBuf,
    pub repository_root: PathBuf,
    pub branch: String,
    pub target_branch: String,
    pub baseline_commit: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandoffOutcome {
    Merged {
        commit_sha: String,
    },
    NothingToMerge,
    Stopped {
        reason: &'static str,
        detail: String,
    },
}

fn safe_segment(value: &str, fallback: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            out.push(ch);
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-');
    let clipped: String = trimmed.chars().take(48).collect();
    if clipped.is_empty() {
        fallback.to_owned()
    } else {
        clipped
    }
}

fn git_output(cwd: &Path, args: &[&str]) -> io::Result<Output> {
    let mut command = Command::new("git");
    for (key, _) in env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            command.env_remove(key);
        }
    }
    command
        .args([
            "--no-pager",
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
            "-c",
            if cfg!(windows) {
                "core.hooksPath=NUL"
            } else {
                "core.hooksPath=/dev/null"
            },
            "-c",
            "submodule.recurse=false",
            "-c",
            "maintenance.auto=false",
        ])
        .args(args)
        .current_dir(cwd)
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .output()
}

fn local_checkout_git(cwd: &Path, args: &[&str]) -> Result<String, ProjectError> {
    // Git can launch configured clean/smudge/process commands even for checkout
    // and status. Preparation may only affect Git metadata and the new checkout.
    let config = git_output(
        cwd,
        &[
            "config",
            "--null",
            "--name-only",
            "--get-regexp",
            r"^filter\..*\.(clean|smudge|process)$",
        ],
    )
    .map_err(|_| ProjectError::code("GIT_FILTER_CONFIG_UNAVAILABLE"))?;
    let keys = match config.status.code() {
        Some(0) => String::from_utf8(config.stdout)
            .map_err(|_| ProjectError::code("GIT_FILTER_CONFIG_UNAVAILABLE"))?,
        Some(1) => String::new(),
        _ => return Err(ProjectError::code("GIT_FILTER_CONFIG_UNAVAILABLE")),
    };
    let mut overrides = Vec::new();
    for key in keys.split_terminator('\0') {
        if overrides.len() >= 256 || key.contains('=') || key.chars().any(char::is_control) {
            return Err(ProjectError::code("GIT_FILTER_CONFIG_UNAVAILABLE"));
        }
        overrides.push(format!("{key}="));
    }
    let prefix = overrides.iter().flat_map(|key| ["-c", key.as_str()]);
    run_git(cwd, &prefix.chain(args.iter().copied()).collect::<Vec<_>>())
}

fn git_path_arg(path: &Path) -> Option<std::borrow::Cow<'_, str>> {
    let value = path.to_str()?;
    #[cfg(windows)]
    {
        if let Some(unc) = value.strip_prefix(r"\\?\UNC\") {
            return Some(std::borrow::Cow::Owned(format!(r"\\{unc}")));
        }
        if let Some(drive) = value.strip_prefix(r"\\?\") {
            return Some(std::borrow::Cow::Borrowed(drive));
        }
    }
    Some(std::borrow::Cow::Borrowed(value))
}

fn run_git(cwd: &Path, args: &[&str]) -> Result<String, ProjectError> {
    let output =
        git_output(cwd, args).map_err(|e| ProjectError::new("GIT_ERROR", e.to_string()))?;
    if !output.status.success() {
        return Err(ProjectError::new(
            "GIT_ERROR",
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    String::from_utf8(output.stdout)
        .map(|stdout| stdout.trim_end_matches(['\r', '\n']).to_owned())
        .map_err(|_| ProjectError::code("GIT_INVALID_OUTPUT"))
}

pub(crate) fn repository_root(path: &Path) -> Option<String> {
    run_git(path, &["rev-parse", "--show-toplevel"]).ok()
}

fn git_path(path: &Path, flag: &str) -> Option<PathBuf> {
    let value = run_git(path, &["rev-parse", flag]).ok()?;
    path.join(value).canonicalize().ok()
}

fn valid_oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn resolve_commit(repo: &Path, reference: &str) -> Option<String> {
    let commit = run_git(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{reference}^{{commit}}"),
        ],
    )
    .ok()?;
    valid_oid(&commit).then_some(commit)
}

fn valid_repo_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 256
        && !key.starts_with('.')
        && key != "node_modules"
        && !key
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '/' | '\\' | ':'))
        && crate::memory_secret_reason(key).is_none()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RepoCandidate {
    repo_key: String,
    #[serde(skip)]
    root: PathBuf,
    #[serde(skip)]
    common_dir: PathBuf,
}

fn candidate(root: &Path, checkout: &Path, key: &str) -> Result<RepoCandidate, &'static str> {
    let top = git_path(checkout, "--show-toplevel").ok_or("git_discovery_failed")?;
    let git_dir = git_path(checkout, "--absolute-git-dir").ok_or("git_discovery_failed")?;
    let common_dir = git_path(checkout, "--git-common-dir").ok_or("git_discovery_failed")?;
    if top != checkout || !git_dir.starts_with(root) || !common_dir.starts_with(root) {
        return Err("target_not_authorized");
    }
    Ok(RepoCandidate {
        repo_key: key.to_owned(),
        root: top,
        common_dir,
    })
}

fn discover(root: &Path) -> Result<Vec<RepoCandidate>, &'static str> {
    let output =
        git_output(root, &["rev-parse", "--show-toplevel"]).map_err(|_| "git_discovery_failed")?;
    if output.status.success() {
        return candidate(root, root, ".").map(|repo| vec![repo]);
    }
    if !String::from_utf8_lossy(&output.stderr).starts_with("fatal: not a git repository") {
        return Err("git_discovery_failed");
    }
    match fs::symlink_metadata(root.join(".git")) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        _ => return Err("git_discovery_failed"),
    }
    // Match the Bot Git controls' direct-child scope. Stop if discovery cannot
    // prove that the bounded result is complete.
    let entries = fs::read_dir(root).map_err(|_| "git_discovery_failed")?;
    let mut repos = Vec::new();
    let mut unauthorized = false;
    for (index, entry) in entries.enumerate() {
        if index == 4096 || repos.len() > 16 {
            return Err("git_discovery_limit");
        }
        let entry = entry.map_err(|_| "git_discovery_failed")?;
        if !entry
            .file_type()
            .map_err(|_| "git_discovery_failed")?
            .is_dir()
        {
            continue;
        }
        let directory = entry.path();
        let name = entry.file_name();
        let Some(key) = name.to_str().filter(|key| valid_repo_key(key)) else {
            continue;
        };
        match fs::symlink_metadata(directory.join(".git")) {
            Ok(marker) if marker.is_dir() || marker.is_file() => {
                match candidate(root, &directory, key) {
                    Ok(repo) => repos.push(repo),
                    Err("target_not_authorized") => unauthorized = true,
                    Err(reason) => return Err(reason),
                }
            }
            Ok(_) => return Err("git_discovery_failed"),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err("git_discovery_failed"),
        }
    }
    if repos.len() > 16 {
        return Err("git_discovery_limit");
    }
    if repos.is_empty() && unauthorized {
        return Err("target_not_authorized");
    }
    repos.sort_by(|a, b| a.repo_key.cmp(&b.repo_key));
    Ok(repos)
}

fn current_branch(path: &Path) -> Result<Option<String>, &'static str> {
    let head = git_output(path, &["symbolic-ref", "--quiet", "HEAD"])
        .map_err(|_| "git_discovery_failed")?;
    match head.status.code() {
        Some(0) => String::from_utf8(head.stdout)
            .ok()
            .and_then(|head| {
                head.trim_end_matches(['\r', '\n'])
                    .strip_prefix("refs/heads/")
                    .map(str::to_owned)
            })
            .map(Some)
            .ok_or("git_discovery_failed"),
        Some(1) => Ok(None),
        _ => Err("git_discovery_failed"),
    }
}

fn safe_base_ref(reference: &str) -> bool {
    !reference.is_empty()
        && reference.len() <= 255
        && !reference.starts_with('-')
        && reference != "@"
        && !reference
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
        && crate::memory_secret_reason(reference).is_none()
}

fn baseline(root: &Path, input: Option<&str>) -> Result<String, &'static str> {
    // Accept HEAD and named refs. Resolve exact, unambiguous names locally.
    let Some(reference) = input.filter(|reference| *reference != "HEAD") else {
        return resolve_commit(root, "HEAD").ok_or("head_unresolved");
    };
    if !safe_base_ref(reference)
        || run_git(root, &["check-ref-format", "--allow-onelevel", reference]).is_err()
    {
        return Err("invalid_base_ref");
    }
    let refs = if reference.starts_with("refs/") {
        vec![reference.to_owned()]
    } else {
        ["heads", "remotes", "tags"]
            .map(|kind| format!("refs/{kind}/{reference}"))
            .to_vec()
    };
    let mut matches = refs
        .iter()
        .filter_map(|reference| resolve_commit(root, reference));
    match (matches.next(), matches.next()) {
        (Some(sha), None) => Ok(sha),
        (None, _) => Err("base_ref_unresolved"),
        _ => Err("base_ref_ambiguous"),
    }
}

fn registered_worktree(target: &Path, worktree: &Path, branch: &str) -> bool {
    let Ok(list) = run_git(target, &["worktree", "list", "--porcelain", "-z"]) else {
        return false;
    };
    let branch_line = format!("branch refs/heads/{branch}");
    list.split("\0\0").any(|entry| {
        let mut fields = entry.split('\0');
        fields
            .next()
            .and_then(|field| field.strip_prefix("worktree "))
            .and_then(|path| Path::new(path).canonicalize().ok())
            .as_deref()
            == Some(worktree)
            && fields.any(|field| field == branch_line)
    })
}

fn verify_worktree(
    worktree: &Path,
    target: &Path,
    common: &Path,
    branch: &str,
    base: &str,
) -> bool {
    let Ok(canonical) = worktree.canonicalize() else {
        return false;
    };
    canonical != target
        && git_path(&canonical, "--show-toplevel").as_ref() == Some(&canonical)
        && git_path(target, "--git-common-dir").as_deref() == Some(common)
        && git_path(&canonical, "--git-common-dir").as_deref() == Some(common)
        && git_path(&canonical, "--absolute-git-dir")
            .is_some_and(|git_dir| git_dir.parent() == Some(common.join("worktrees").as_path()))
        && current_branch(&canonical).ok().flatten().as_deref() == Some(branch)
        && registered_worktree(target, &canonical, branch)
        && valid_oid(base)
        && run_git(&canonical, &["merge-base", "--is-ancestor", base, "HEAD"]).is_ok()
}

pub(crate) fn verify_binding(binding: &Value) -> bool {
    let paths = binding["worktreePath"]
        .as_str()
        .zip(binding["targetWorkspacePath"].as_str());
    let facts = binding["branch"]
        .as_str()
        .zip(binding["baselineCommit"].as_str());
    let Some(((tree, target), (branch, base))) = paths.zip(facts) else {
        return false;
    };
    let tree = Path::new(tree);
    let target = Path::new(target);
    match binding["repoCommonDir"].as_str() {
        Some(common) => {
            let execution_root = binding["executionRoot"].as_str().map(Path::new);
            binding["repoRoot"] == binding["targetWorkspacePath"]
                && binding["taskBranch"] == branch
                && binding["baseSha"] == base
                && execution_root.is_some_and(|root| {
                    root == tree && tree.canonicalize().as_deref().ok() == Some(root)
                })
                && verify_worktree(tree, target, Path::new(common), branch, base)
        }
        None => git_path(target, "--git-common-dir")
            .is_some_and(|common| verify_worktree(tree, target, &common, branch, base)),
    }
}

pub(crate) fn verify_target(workspace: &Path, binding: &Value) -> bool {
    let Ok(root) = workspace.canonicalize() else {
        return false;
    };
    if let Some(key) = binding["repoKey"].as_str() {
        let checkout = if key == "." {
            root.clone()
        } else if valid_repo_key(key) {
            root.join(key)
        } else {
            return false;
        };
        return fs::symlink_metadata(&checkout).is_ok_and(|metadata| metadata.is_dir())
            && candidate(&root, &checkout, key).is_ok_and(|repo| {
                binding["repoRoot"].as_str().map(Path::new) == Some(repo.root.as_path())
                    && binding["repoCommonDir"].as_str().map(Path::new)
                        == Some(repo.common_dir.as_path())
            });
    }
    binding["requestedIsolation"] != "auto"
        || (binding["executionRoot"].as_str().map(Path::new) == Some(root.as_path())
            && discover(&root).is_ok_and(|repos| repos.is_empty()))
}

pub(crate) fn block_binding(binding: &mut Value, stage: &str, reason: &str) {
    let repo = binding["repoKey"].clone();
    let dirty = binding["mainTreeDirty"] == true;
    if binding["worktreePath"].is_string() {
        binding["priorWorktreePath"] = binding["worktreePath"].clone();
    }
    if let Some(binding) = binding.as_object_mut() {
        for key in [
            "effectiveIsolation",
            "executionIsolation",
            "executionRoot",
            "worktreePath",
        ] {
            binding.remove(key);
        }
        binding.insert(
            "isolationDiagnostic".into(),
            json!({
                "stage": stage, "reasonCode": reason, "repoInput": repo, "dirtyNotice": dirty,
            }),
        );
    }
}

pub(crate) fn in_place_binding(requested: &str, path: &Path) -> Value {
    json!({
        "requestedIsolation": requested, "effectiveIsolation": "none", "executionIsolation": "none",
        "executionRoot": path, "targetWorkspacePath": path,
    })
}

#[derive(Clone, Copy)]
pub(crate) enum Baseline<'a> {
    Named(Option<&'a str>),
    Frozen(&'a str),
}

pub struct GoalWorktreeAdapter {
    worktrees_root: PathBuf,
    branch_prefix: String,
}

impl GoalWorktreeAdapter {
    pub fn new(data_home: impl AsRef<Path>, branch_prefix: Option<&str>) -> Self {
        let prefix = branch_prefix
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("PeerAgent");
        Self {
            worktrees_root: data_home.as_ref().join("goal-plans").join("worktrees"),
            branch_prefix: prefix.trim_end_matches('/').to_owned(),
        }
    }

    pub fn worktree_dir(&self, plan_id: &str) -> PathBuf {
        let seg = safe_segment(plan_id, "plan");
        self.worktrees_root.join(&seg).join(&seg)
    }

    pub(crate) fn bind(
        &self,
        plan_id: &str,
        workspace: &Path,
        slug: &str,
        isolation: &str,
        target: Option<&str>,
        base: Baseline<'_>,
    ) -> Value {
        let frozen_review = matches!(base, Baseline::Frozen(_));
        let isolate = frozen_review || isolation != "none";
        let requires_git = isolation == "worktree" || !matches!(base, Baseline::Named(None));
        let mut binding = json!({ "requestedIsolation": isolation });
        if let Baseline::Named(Some(reference)) = base {
            binding["pendingBaseRef"] = json!(if safe_base_ref(reference) {
                reference
            } else {
                "[redacted]"
            });
        }
        if let Baseline::Frozen(commit) = base {
            binding["pendingReviewCommit"] = json!(if valid_oid(commit) {
                commit
            } else {
                "[redacted]"
            });
            binding["readOnlyReview"] = json!(true);
        }
        let reject = |mut binding: Value, stage, reason, candidates: &[RepoCandidate]| {
            block_binding(&mut binding, stage, reason);
            let diagnostic = &mut binding["isolationDiagnostic"];
            if reason == "needs-target" {
                diagnostic["candidates"] = json!(candidates);
            }
            diagnostic["repoInput"] = json!(target.map(|key| {
                if key == "." || valid_repo_key(key) {
                    key
                } else {
                    "[redacted]"
                }
            }));
            binding
        };
        let Ok(root) = workspace.canonicalize() else {
            return reject(binding, "discovery", "workspace_unavailable", &[]);
        };
        let repos = match discover(&root) {
            Ok(repos) => repos,
            Err("target_not_authorized") if target.is_some() => {
                return reject(binding, "discovery", "needs-target", &[]);
            }
            Err(reason) => return reject(binding, "discovery", reason, &[]),
        };
        let repo = match (target, repos.as_slice()) {
            (None, []) if !requires_git => {
                return in_place_binding(isolation, &root);
            }
            (None, []) => return reject(binding, "discovery", "git_not_repository", &[]),
            (None, [repo]) => Some(repo),
            (Some(key), _) => repos.iter().find(|repo| repo.repo_key == key),
            _ => None,
        };
        let Some(repo) = repo else {
            return reject(binding, "discovery", "needs-target", &repos);
        };
        binding["repoKey"] = json!(repo.repo_key);
        binding["repoRoot"] = json!(repo.root);
        binding["repoCommonDir"] = json!(repo.common_dir);
        let target_branch = match current_branch(&repo.root) {
            Ok(branch) => branch,
            Err(reason) => return reject(binding, "base_ref", reason, &[]),
        };
        let (reference, resolved) = match base {
            Baseline::Named(reference) => {
                (reference.unwrap_or("HEAD"), baseline(&repo.root, reference))
            }
            Baseline::Frozen(commit) => (
                commit,
                valid_oid(commit)
                    .then(|| resolve_commit(&repo.root, commit))
                    .flatten()
                    .ok_or("review_commit_unresolved"),
            ),
        };
        let sha = match resolved {
            Ok(sha) => sha,
            Err(reason) => return reject(binding, "base_ref", reason, &[]),
        };
        let dirty = local_checkout_git(
            &repo.root,
            &["status", "--porcelain", "--untracked-files=normal"],
        )
        .ok()
        .map(|status| !status.is_empty());
        if let Some(fields) = binding.as_object_mut() {
            fields.remove("pendingBaseRef");
            fields.remove("pendingReviewCommit");
        }
        if !isolate {
            binding["executionIsolation"] = json!("none");
            binding["effectiveIsolation"] = json!("none");
            binding["executionRoot"] = json!(repo.root);
        }
        binding["targetWorkspacePath"] = json!(repo.root);
        binding["baseRef"] = json!(reference);
        binding["baseSha"] = json!(sha);
        binding["baseCommit"] = json!(sha);
        binding["baselineCommit"] = json!(sha);
        binding["targetBranch"] = if frozen_review {
            Value::Null
        } else {
            json!(target_branch)
        };
        binding["mainTreeDirty"] = json!(dirty);
        if isolate {
            let slug = safe_segment(slug, "task").replace('.', "-");
            let digest = format!("{:x}", Sha256::digest(plan_id.as_bytes()));
            let branch = format!("{}/task/{slug}-{}", self.branch_prefix, &digest[..16]);
            binding["taskBranch"] = json!(branch);
            binding["branch"] = json!(branch);
            block_binding(&mut binding, "prepare", "preparation_pending");
        }
        binding
    }

    /// Materialize the durable preparation intent. A branch by itself is never
    /// attached or reused, even when it points at the intended commit.
    pub(crate) fn prepare_bound(&self, plan_id: &str, binding: &mut Value, reuse_only: bool) {
        let result = self.materialize(plan_id, binding, reuse_only);
        match result {
            Ok(path) => {
                binding["executionRoot"] = json!(path);
                binding["worktreePath"] = json!(path);
                binding["effectiveIsolation"] = json!("worktree");
                binding["executionIsolation"] = json!("worktree");
                if let Some(fields) = binding.as_object_mut() {
                    fields.remove("isolationDiagnostic");
                    fields.remove("priorWorktreePath");
                }
            }
            Err((stage, reason)) => block_binding(binding, stage, reason),
        }
    }

    fn materialize(
        &self,
        plan_id: &str,
        binding: &Value,
        reuse_only: bool,
    ) -> Result<PathBuf, (&'static str, &'static str)> {
        let invalid = ("verify", "worktree_identity_mismatch");
        let repo = Path::new(binding["repoRoot"].as_str().ok_or(invalid)?);
        let common = Path::new(binding["repoCommonDir"].as_str().ok_or(invalid)?);
        let branch = binding["taskBranch"].as_str().ok_or(invalid)?;
        let base = binding["baseSha"].as_str().ok_or(invalid)?;
        if git_path(repo, "--show-toplevel").as_deref() != Some(repo)
            || git_path(repo, "--git-common-dir").as_deref() != Some(common)
        {
            return Err(invalid);
        }
        let path = self.worktree_dir(plan_id);
        let parent = path.parent().ok_or(invalid)?;
        let io_error = ("prepare", "worktree_io_error");
        fs::create_dir_all(&self.worktrees_root).map_err(|_| io_error)?;
        let managed = self.worktrees_root.canonicalize().map_err(|_| io_error)?;
        match fs::create_dir(parent) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(_) => return Err(io_error),
        }
        let canonical_parent = parent.canonicalize().map_err(|_| io_error)?;
        if canonical_parent != managed.join(parent.file_name().ok_or(invalid)?) {
            return Err(invalid);
        }
        let path = canonical_parent.join(path.file_name().ok_or(invalid)?);
        match fs::symlink_metadata(&path) {
            Ok(metadata) => {
                if !metadata.is_dir()
                    || path.canonicalize().as_deref().ok() != Some(&path)
                    || !verify_worktree(&path, repo, common, branch, base)
                {
                    return Err(invalid);
                }
                return Ok(path);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err(io_error),
        }
        if reuse_only {
            return Err(invalid);
        }
        let reference = format!("refs/heads/{branch}");
        let check = git_output(repo, &["show-ref", "--verify", "--quiet", &reference])
            .map_err(|_| io_error)?;
        match check.status.code() {
            Some(0) => return Err(("prepare", "task_branch_conflict")),
            Some(1) => {}
            _ => return Err(("prepare", "git_preparation_failed")),
        }
        let path_arg = git_path_arg(&path).ok_or(io_error)?;
        local_checkout_git(repo, &["worktree", "add", "-b", branch, &path_arg, base])
            .map_err(|_| ("prepare", "git_preparation_failed"))?;
        if !verify_worktree(&path, repo, common, branch, base)
            || resolve_commit(&path, "HEAD").as_deref() != Some(base)
        {
            return Err(invalid);
        }
        Ok(path)
    }

    /// Create an isolated checkout for callers that do not persist a plan.
    pub fn prepare(
        &self,
        plan_id: &str,
        workspace: &Path,
        slug: Option<&str>,
    ) -> Result<WorktreeHandle, ProjectError> {
        self.prepare_handle(
            plan_id,
            workspace,
            slug.unwrap_or(plan_id),
            Baseline::Named(None),
        )
    }

    #[cfg(test)]
    pub(crate) fn prepare_frozen_review(
        &self,
        plan_id: &str,
        workspace: &Path,
        commit: &str,
    ) -> Result<WorktreeHandle, ProjectError> {
        self.prepare_handle(plan_id, workspace, plan_id, Baseline::Frozen(commit))
    }

    fn prepare_handle(
        &self,
        plan_id: &str,
        workspace: &Path,
        slug: &str,
        base: Baseline<'_>,
    ) -> Result<WorktreeHandle, ProjectError> {
        let mut binding = self.bind(plan_id, workspace, slug, "worktree", None, base);
        if binding["taskBranch"].is_string() {
            self.prepare_bound(plan_id, &mut binding, false);
        }
        let field = |key| {
            binding[key]
                .as_str()
                .ok_or_else(|| ProjectError::code("GIT_ERROR"))
        };
        Ok(WorktreeHandle {
            workspace_path: workspace.to_owned(),
            worktree_path: PathBuf::from(field("worktreePath")?),
            repository_root: PathBuf::from(field("repoRoot")?),
            branch: field("taskBranch")?.to_owned(),
            target_branch: binding["targetBranch"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            baseline_commit: field("baseSha")?.to_owned(),
        })
    }

    /// Lists changed paths in a worktree relative to its baseline commit (staged, committed, or working).
    pub fn changed_files(&self, handle: &WorktreeHandle) -> Vec<String> {
        let mut files = Vec::new();
        if let Ok(committed) = run_git(
            &handle.worktree_path,
            &[
                "diff",
                "--name-only",
                &format!("{}..HEAD", handle.baseline_commit),
            ],
        ) {
            files.extend(
                committed
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .map(str::to_owned),
            );
        }
        if let Ok(status) = run_git(&handle.worktree_path, &["status", "--porcelain"]) {
            for line in status.lines() {
                if line.len() > 3 {
                    let path = line[3..].trim().to_owned();
                    if !path.is_empty() && !files.contains(&path) {
                        files.push(path);
                    }
                }
            }
        }
        files
    }

    /// Safely merge the worktree task branch into the target workspace branch only when
    /// target workspace is clean and on `target_branch`. Never auto-pushes or force-merges.
    pub fn handoff_merge(&self, handle: &WorktreeHandle) -> Result<HandoffOutcome, ProjectError> {
        let wt_dirty = run_git(&handle.worktree_path, &["status", "--porcelain"])?;
        if !wt_dirty.is_empty() {
            return Ok(HandoffOutcome::Stopped {
                reason: "worktree_dirty",
                detail: "task worktree has uncommitted changes".to_owned(),
            });
        }
        let task_head = run_git(&handle.worktree_path, &["rev-parse", "HEAD"])?;
        if task_head == handle.baseline_commit {
            return Ok(HandoffOutcome::NothingToMerge);
        }
        let target_dirty = run_git(&handle.repository_root, &["status", "--porcelain"])?;
        if !target_dirty.is_empty() {
            return Ok(HandoffOutcome::Stopped {
                reason: "target_workspace_dirty",
                detail: "target workspace has uncommitted changes".to_owned(),
            });
        }
        if handle.target_branch.is_empty() {
            return Ok(HandoffOutcome::Stopped {
                reason: "target_branch_unbound",
                detail: "a named target branch is required".to_owned(),
            });
        }
        let current_branch = run_git(
            &handle.repository_root,
            &["symbolic-ref", "--short", "HEAD"],
        )
        .unwrap_or_default();
        if current_branch != handle.target_branch {
            return Ok(HandoffOutcome::Stopped {
                reason: "target_branch_changed",
                detail: format!(
                    "expected branch {}, currently on {}",
                    handle.target_branch, current_branch
                ),
            });
        }
        match run_git(
            &handle.repository_root,
            &["merge", "--no-edit", &handle.branch],
        ) {
            Ok(_) => {
                let sha = run_git(&handle.repository_root, &["rev-parse", "HEAD"])?;
                Ok(HandoffOutcome::Merged { commit_sha: sha })
            }
            Err(err) => {
                let _ = run_git(&handle.repository_root, &["merge", "--abort"]);
                Ok(HandoffOutcome::Stopped {
                    reason: "merge_conflict",
                    detail: err.detail,
                })
            }
        }
    }

    /// Remove worktree only if clean; dirty worktrees are preserved for recovery.
    pub fn cleanup_if_clean(&self, handle: &WorktreeHandle) -> Result<bool, ProjectError> {
        if !handle.worktree_path.exists() {
            return Ok(true);
        }
        let status = run_git(&handle.worktree_path, &["status", "--porcelain"]).unwrap_or_default();
        if !status.is_empty() {
            return Ok(false);
        }
        let wt_str = git_path_arg(&handle.worktree_path)
            .ok_or_else(|| ProjectError::code("GIT_INVALID_OUTPUT"))?;
        run_git(&handle.repository_root, &["worktree", "remove", &wt_str])?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn worktree_prepare_detect_changes_merge_and_cleanup() {
        let dir = tempdir().unwrap();
        let repo = dir.path().join("repo");
        let home = dir.path().join("home");
        fs::create_dir_all(&repo).unwrap();
        run_git(&repo, &["init", "-b", "main"]).unwrap();
        run_git(&repo, &["config", "user.email", "test@example.com"]).unwrap();
        run_git(&repo, &["config", "user.name", "Test"]).unwrap();
        fs::write(repo.join("README.md"), "hello\n").unwrap();
        run_git(&repo, &["add", "."]).unwrap();
        run_git(&repo, &["commit", "-m", "init"]).unwrap();

        let adapter = GoalWorktreeAdapter::new(&home, Some("PeerAgent"));
        let handle = adapter.prepare("plan-123", &repo, Some("fix-one")).unwrap();
        assert!(handle.worktree_path.join("README.md").exists());

        fs::write(handle.worktree_path.join("new.txt"), "data\n").unwrap();
        assert_eq!(adapter.changed_files(&handle), vec!["new.txt"]);
        run_git(&handle.worktree_path, &["add", "new.txt"]).unwrap();
        run_git(&handle.worktree_path, &["commit", "-m", "add new"]).unwrap();

        let merged = adapter.handoff_merge(&handle).unwrap();
        assert!(matches!(merged, HandoffOutcome::Merged { .. }));
        assert!(repo.join("new.txt").exists());
        assert!(adapter.cleanup_if_clean(&handle).unwrap());
    }
}

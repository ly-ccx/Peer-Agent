//! Git worktree and task-branch isolation adapter for parallel delegated write sessions.
//!
//! Matches `packages/runtime-node/src/project-agent/goal-worktree-adapter.mjs` (ADR 68, ADR 79, ADR 80):
//! - Stores isolated worktrees under `<data_home>/goal-plans/worktrees/<planId>/`.
//! - Binds target branch to live workspace HEAD at spawn time (ADR 79).
//! - Never force-merges dirty workspaces or pushes to remotes automatically.

use crate::{ProjectError, now_iso};
use peer_protocol::{ExecutionResourceOwner, ExecutionResourceScope, WorktreeResourceAction};
use peer_store::{
    ExecutionResourceStore, OwnedResourceClaim, ResourceAcquire, WorktreeOperationIntent,
    WorktreeReconciliation,
};
mod commit_provider;
mod hook_scan;
mod read_roots;
pub(crate) use lifecycle::targets::*;
pub(crate) use read_roots::{resolve_lead_worktrees, resolve_verified_sibling_worktrees};
mod lifecycle;
mod structured_diff;
pub(crate) mod workbench;
pub(crate) use commit_provider::{TASK_COMMIT_CAPABILITY, TaskCommitProvider};
pub(crate) use hook_scan::scan_handoff;
pub(crate) use lifecycle::{CleanupIntent, DeliverySnapshot, MergeIntent};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::{Command, Output},
};
pub use structured_diff::{DiffFileEntry, StructuredWorktreeDiff};

mod recovery;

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
        diagnostics: Value,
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

fn task_branch_suffix(plan_id: &str) -> String {
    let digest = format!("{:x}", Sha256::digest(plan_id.as_bytes()));
    digest[..16].to_owned()
}

#[derive(Clone, Copy, Default)]
struct GitEnvironment<'a> {
    publish: bool,
    index: Option<&'a Path>,
    object_overlay: Option<(&'a Path, &'a Path)>,
}

fn git_output(cwd: &Path, args: &[&str]) -> io::Result<Output> {
    git_output_with_environment(cwd, args, GitEnvironment::default())
}

fn git_output_with_environment(
    cwd: &Path,
    args: &[&str],
    environment: GitEnvironment<'_>,
) -> io::Result<Output> {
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
    if let Some(index) = environment.index {
        command.env("GIT_INDEX_FILE", index);
    }
    if let Some((private, shared)) = environment.object_overlay {
        let alternate = env::join_paths([shared]).map_err(io::Error::other)?;
        command.env("GIT_OBJECT_DIRECTORY", private);
        command.env("GIT_ALTERNATE_OBJECT_DIRECTORIES", alternate);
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
            "-c",
            "rerere.enabled=false",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(cwd)
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env(
            "GIT_ALLOW_PROTOCOL",
            if environment.publish {
                "https:ssh:file"
            } else {
                ""
            },
        )
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .output()
}

fn local_checkout_git(cwd: &Path, args: &[&str]) -> Result<String, ProjectError> {
    git_result(local_checkout_output(cwd, args)?)
}

fn local_checkout_output(cwd: &Path, args: &[&str]) -> Result<Output, ProjectError> {
    local_checkout_output_with_environment(cwd, args, GitEnvironment::default())
}

fn local_checkout_output_with_environment(
    cwd: &Path,
    args: &[&str],
    environment: GitEnvironment<'_>,
) -> Result<Output, ProjectError> {
    let overrides = local_checkout_overrides(cwd, args)?;
    let prefix = overrides.iter().flat_map(|key| ["-c", key.as_str()]);
    git_output_with_environment(
        cwd,
        &prefix.chain(args.iter().copied()).collect::<Vec<_>>(),
        environment,
    )
    .map_err(git_io_error)
}

fn local_checkout_overrides(cwd: &Path, args: &[&str]) -> Result<Vec<String>, ProjectError> {
    // Git can launch configured clean/smudge/process commands even for checkout
    // and status. Preparation may only affect Git metadata and the new checkout.
    let config = git_output(
        cwd,
        &[
            "config",
            "--null",
            "--name-only",
            "--get-regexp",
            r"^(filter\..*\.(clean|smudge|process)|merge\..*\.driver)$",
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
        if key.starts_with("merge.") {
            if args.first() == Some(&"merge") {
                return Err(ProjectError::code("GIT_MERGE_DRIVER_UNSUPPORTED"));
            }
            continue;
        }
        if overrides.len() >= 256 || key.contains('=') || key.chars().any(char::is_control) {
            return Err(ProjectError::code("GIT_FILTER_CONFIG_UNAVAILABLE"));
        }
        overrides.push(format!("{key}="));
    }
    Ok(overrides)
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
    let output = git_output(cwd, args).map_err(git_io_error)?;
    git_result(output)
}

fn git_io_error(error: io::Error) -> ProjectError {
    ProjectError::new("GIT_ERROR", error.to_string())
}

fn git_result(output: Output) -> Result<String, ProjectError> {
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

pub(crate) fn valid_oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(crate) fn resolve_commit(repo: &Path, reference: &str) -> Option<String> {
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

pub(crate) fn baseline_repo_key(key: &str) -> bool {
    key == "." || valid_repo_key(key)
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

const SKIP_DISCOVERY_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    ".venv",
    "venv",
    "dist",
    "build",
    ".next",
    ".cache",
    "__pycache__",
    "Library",
];

#[cfg(test)]
static DISCOVER_CALL_COUNTS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<PathBuf, u64>>,
> = std::sync::OnceLock::new();

#[cfg(test)]
pub(crate) fn discover_call_count_for(root: &Path) -> u64 {
    let key = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    DISCOVER_CALL_COUNTS
        .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .copied()
        .unwrap_or(0)
}

pub(crate) fn root_has_git(root: &Path) -> bool {
    fs::symlink_metadata(root.join(".git")).is_ok_and(|marker| marker.is_dir() || marker.is_file())
}

fn discover(root: &Path) -> Result<Vec<RepoCandidate>, &'static str> {
    #[cfg(test)]
    {
        let key = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let mut counts = DISCOVER_CALL_COUNTS
            .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *counts.entry(key).or_insert(0) += 1;
    }
    match fs::symlink_metadata(root.join(".git")) {
        Ok(marker) if marker.is_dir() || marker.is_file() => {
            return candidate(root, root, ".").map(|repo| vec![repo]);
        }
        Ok(_) => return Err("git_discovery_failed"),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err("git_discovery_failed"),
    }
    let output =
        git_output(root, &["rev-parse", "--show-toplevel"]).map_err(|_| "git_discovery_failed")?;
    if output.status.success() {
        return candidate(root, root, ".").map(|repo| vec![repo]);
    }
    if !String::from_utf8_lossy(&output.stderr).starts_with("fatal: not a git repository") {
        return Err("git_discovery_failed");
    }
    // Bounded direct-child discovery (depth <= 2). Regular files and known heavy
    // non-repo directories are skipped so large non-Git folders never trip the limit.
    let entries = fs::read_dir(root).map_err(|_| "git_discovery_failed")?;
    let mut repos = Vec::new();
    let mut unauthorized = false;
    let mut scanned_dirs = 0usize;
    for entry in entries {
        let entry = entry.map_err(|_| "git_discovery_failed")?;
        if !entry
            .file_type()
            .map_err(|_| "git_discovery_failed")?
            .is_dir()
        {
            continue;
        }
        let name = entry.file_name();
        let Some(key) = name.to_str().filter(|key| valid_repo_key(key)) else {
            continue;
        };
        if SKIP_DISCOVERY_DIRS.contains(&key) {
            continue;
        }
        if scanned_dirs == 4096 || repos.len() > 16 {
            return Err("git_discovery_limit");
        }
        scanned_dirs += 1;
        let directory = entry.path();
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

pub(crate) fn current_branch(path: &Path) -> Result<Option<String>, &'static str> {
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

pub(crate) fn safe_base_ref(reference: &str) -> bool {
    !reference.is_empty()
        && reference.len() <= 255
        && !reference.starts_with('-')
        && reference != "@"
        && !reference
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
        && crate::memory_secret_reason(reference).is_none()
}

pub(crate) fn baseline(root: &Path, input: Option<&str>) -> Result<String, &'static str> {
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

/// Admission for a new Matter, before it can allocate an identity or publish a spec.
/// The supervisor still binds and verifies the actual checkout during preparation.
pub(crate) fn admit_matter_dispatch(
    home: &Path,
    (workspace_id, workspace): (&str, &Path),
    isolation: &str,
    target: Option<&str>,
    base: Option<&str>,
) -> Result<Option<String>, ProjectError> {
    let reject = |code, message, reason, candidates: &[&str]| {
        ProjectError::new(
            code,
            json!({"message":message,"reasonCode":reason,"candidateRepos":candidates}).to_string(),
        )
    };
    let discovery_error = |reason| {
        reject(
            "WORKTREE_ADMISSION_REJECTED",
            "Git repository discovery could not verify the workspace. Check the workspace registration and target_repo.",
            reason,
            &[],
        )
    };
    let root = workspace
        .canonicalize()
        .map_err(|_| discovery_error("workspace_unavailable"))?;
    if crate::global_bot::non_git_sandbox(home, &root) {
        if isolation == "worktree" || target.is_some() || base.is_some() {
            return Err(reject(
                "WORKTREE_REQUIRES_GIT_REPO",
                "Worktree isolation requires a Git repository with a committed HEAD. Use in_place or read_only isolation for a non-Git workspace.",
                "git_not_repository",
                &[],
            ));
        }
        return Ok(None);
    }
    if isolation == "none" && target.is_none() && base.is_none() {
        return Ok(None);
    }
    // For automatic binding without an explicit target_repo/base_ref, only inspect the
    // workspace root's own `.git` in O(1). Non-Git folders (including large directories
    // and multi-repo parents) fall back directly to in_place with zero directory scan.
    if isolation == "auto"
        && target.is_none()
        && crate::git_baselines::resolve_dispatch_base(home, workspace_id, None, base).is_none()
    {
        if !root_has_git(&root) {
            return Ok(None);
        }
        let repo = candidate(&root, &root, ".").map_err(discovery_error)?;
        if baseline(&repo.root, None).is_err() {
            return Ok(None);
        }
        workbench::guard_path(
            home,
            &repo.root,
            &repo.common_dir,
            current_branch(&repo.root)
                .map_err(discovery_error)?
                .as_deref()
                .unwrap_or_default(),
        )?;
        return Ok(Some(repo.repo_key));
    }
    let repos = discover(&root).map_err(discovery_error)?;
    let candidates: Vec<_> = repos
        .iter()
        .filter(|repo| baseline(&repo.root, None).is_ok())
        .map(|repo| repo.repo_key.as_str())
        .collect();
    let repo = match (target, repos.as_slice()) {
        (Some(key), _) => repos.iter().find(|repo| repo.repo_key == key),
        (None, [repo])
            if !candidates.is_empty() && (isolation != "worktree" || repo.repo_key == ".") =>
        {
            Some(repo)
        }
        (None, [])
            if isolation != "worktree"
                && crate::git_baselines::resolve_dispatch_base(home, workspace_id, None, base)
                    .is_none() =>
        {
            return Ok(None);
        }
        (None, _) if !candidates.is_empty() => {
            return Err(reject(
                "TARGET_REPO_REQUIRED",
                "Specify target_repo as an eligible repository relative to the workspace for git_worktree isolation, or use in_place or read_only isolation.",
                "needs-target",
                &candidates,
            ));
        }
        (None, _) => {
            return Err(reject(
                "WORKTREE_REQUIRES_GIT_REPO",
                "Worktree isolation requires a Git repository with a committed HEAD. Use in_place (shared_workspace) or read_only isolation for a non-Git workspace.",
                if repos.is_empty() {
                    "git_not_repository"
                } else {
                    "head_unresolved"
                },
                &[],
            ));
        }
    };
    let Some(repo) = repo.filter(|repo| candidates.contains(&repo.repo_key.as_str())) else {
        return Err(reject(
            "INVALID_TARGET_REPO",
            "The requested target_repo must name an authorized Git repository within the workspace with a committed HEAD.",
            if repo.is_some() {
                "head_unresolved"
            } else {
                "target_not_authorized"
            },
            &candidates,
        ));
    };
    workbench::guard_path(
        home,
        &repo.root,
        &repo.common_dir,
        current_branch(&repo.root)
            .map_err(discovery_error)?
            .as_deref()
            .unwrap_or_default(),
    )?;
    let base =
        crate::git_baselines::resolve_dispatch_base(home, workspace_id, Some(&repo.repo_key), base);
    baseline(&repo.root, base.as_deref()).map_err(|reason| {
        reject(
            "WORKTREE_ADMISSION_REJECTED",
            "The Git base_ref could not be resolved to a commit in the target repository.",
            reason,
            &candidates,
        )
    })?;
    Ok((isolation != "none").then(|| repo.repo_key.clone()))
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

/// Capture L1 identity without rendering the binary patch. The independent
/// review and merge paths still require the full registered checkout snapshot.
pub(crate) fn candidate_gate_head(binding: &Value) -> Result<String, &'static str> {
    use peer_protocol::verification::worktree_gate::*;
    let invalid = INVALID_BINDING;
    let (_tree, repo, oid, ancestor, status) = (|| {
        let tree = Path::new(binding["worktreePath"].as_str()?);
        let root = Path::new(binding["targetWorkspacePath"].as_str()?);
        let common = Path::new(binding["repoCommonDir"].as_str()?);
        let base = binding["baselineCommit"].as_str()?;
        if !valid_oid(base)
            || root.canonicalize().ok()?.as_path() != root
            || tree == root
            || tree.canonicalize().ok()?.as_path() != tree
            || binding["executionRoot"] != binding["worktreePath"]
            || binding["repoRoot"] != binding["targetWorkspacePath"]
            || git2::Repository::open(root)
                .ok()?
                .commondir()
                .canonicalize()
                .ok()?
                != common
        {
            return None;
        }
        let status = local_checkout_git(
            tree,
            &[
                "--no-optional-locks",
                "status",
                "--porcelain=v2",
                "-z",
                "--no-renames",
                "--branch",
                "--untracked-files=all",
                "--ignore-submodules=none",
            ],
        )
        .ok()?;
        let mut lines = status.split_terminator('\0');
        let head = lines.next()?.strip_prefix("# branch.oid ")?;
        if !valid_oid(head)
            || lines.next()?.strip_prefix("# branch.head ")? != binding["branch"].as_str()?
        {
            return None;
        }
        // Keep both git subprocesses for filter discovery and porcelain status.
        // Read the immutable objects in-process, with no checkout or network fetch.
        let repo = git2::Repository::open(tree).ok()?;
        let oid = git2::Oid::from_str(head).ok()?;
        let ancestor = git2::Oid::from_str(base).ok()?;
        if repo.workdir()?.canonicalize().ok()? != tree
            || repo.commondir().canonicalize().ok()? != common
            || repo.path().canonicalize().ok()?.parent()? != common.join("worktrees")
            || repo.head().ok()?.target()? != oid
            || repo.head_detached().ok()?
            || repo.state() != git2::RepositoryState::Clean
            || [
                "MERGE_HEAD",
                "REBASE_HEAD",
                "CHERRY_PICK_HEAD",
                "REVERT_HEAD",
            ]
            .iter()
            .any(|name| repo.path().join(name).try_exists().unwrap_or(true))
        {
            return None;
        }
        Some((tree, repo, oid, ancestor, status))
    })()
    .ok_or(invalid)?;
    let failure = INVALID_COMMIT;
    if oid != ancestor
        && !repo
            .graph_descendant_of(oid, ancestor)
            .map_err(|_| invalid)?
    {
        return Err(invalid);
    }
    let lines = status
        .split_terminator('\0')
        .filter(|line| !line.starts_with("# "));
    let dirty = lines.clone().next().is_some();
    if lines.clone().any(|line| line.starts_with("u ")) {
        return Err(DIRTY_WORKTREE);
    }
    if dirty {
        return Err(DIRTY_WORKTREE);
    }
    if oid == ancestor {
        return Err(NO_CODE_CHANGES);
    }
    if repo.find_commit(oid).map_err(|_| failure)?.tree_id()
        == repo.find_commit(ancestor).map_err(|_| failure)?.tree_id()
    {
        return Err(failure);
    }
    Ok(oid.to_string())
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

pub(crate) fn in_place_delivery_head(binding: &Value) -> Option<String> {
    let root = Path::new(binding["repoRoot"].as_str()?);
    let common = Path::new(binding["repoCommonDir"].as_str()?);
    if binding["executionIsolation"] != "none"
        || binding["executionRoot"].as_str().map(Path::new) != Some(root)
        || git_path(root, "--show-toplevel").as_deref() != Some(root)
        || git_path(root, "--git-common-dir").as_deref() != Some(common)
    {
        return None;
    }
    resolve_commit(root, "HEAD")
}

/// Read-only identity of the authorized checkout, including staged and unstaged changes.
pub(crate) fn candidate_worktree_revision(binding: &Value) -> Option<Value> {
    if !verify_binding(binding) {
        return None;
    }
    let path = Path::new(binding["worktreePath"].as_str()?);
    let commit = resolve_commit(path, "HEAD")?;
    let staged = run_git(
        path,
        &[
            "diff",
            "--cached",
            "--binary",
            "--no-ext-diff",
            "--no-textconv",
            "HEAD",
            "--",
        ],
    )
    .ok()?;
    let unstaged = local_checkout_git(
        path,
        &["diff", "--binary", "--no-ext-diff", "--no-textconv", "--"],
    )
    .ok()?;
    let untracked = run_git(path, &["ls-files", "--others", "--exclude-standard", "-z"]).ok()?;
    let mut files = Vec::new();
    for relative in untracked.split_terminator('\0') {
        let candidate = path.join(relative);
        let physical = candidate.canonicalize().ok()?;
        let metadata = std::fs::symlink_metadata(&candidate).ok()?;
        if physical != candidate || !physical.starts_with(path) || !metadata.is_file() {
            return None;
        }
        let blob = run_git(path, &["hash-object", "--no-filters", "--", relative]).ok()?;
        if !valid_oid(&blob) {
            return None;
        }
        files.push((relative, blob));
    }
    Some(serde_json::json!({
        "commit":commit,"baseSha":binding["baselineCommit"],"repoKey":binding["repoKey"],
        "worktreeIdentity":peer_store::matter::matter_directory_identity(path)? ,
        "clean":staged.is_empty() && unstaged.is_empty() && files.is_empty(),
        "diffDigest":crate::sha256_hex(serde_json::to_string(&(staged, unstaged, files)).ok()?.as_bytes()),
    }))
}

pub(crate) fn matter_worktree_diff(binding: &Value, version: &Value) -> Option<String> {
    if candidate_worktree_revision(binding).as_ref() != Some(version) {
        return None;
    }
    let path = Path::new(binding["worktreePath"].as_str()?);
    let base = binding["baselineCommit"].as_str()?;
    if !valid_oid(base) {
        return None;
    }
    let mut diff = local_checkout_git(
        path,
        &[
            "diff",
            "--binary",
            "--no-ext-diff",
            "--no-textconv",
            base,
            "--",
        ],
    )
    .ok()?;
    let untracked = run_git(path, &["ls-files", "--others", "--exclude-standard", "-z"]).ok()?;
    for relative in untracked.split_terminator('\0') {
        let file = path.join(relative);
        if file.canonicalize().ok()? != file || !file.starts_with(path) || !file.is_file() {
            return None;
        }
        let output = local_checkout_output(
            path,
            &[
                "diff",
                "--no-index",
                "--binary",
                "--no-ext-diff",
                "--no-textconv",
                "--",
                "/dev/null",
                relative,
            ],
        )
        .ok()?;
        if !output.status.success() && output.status.code() != Some(1) {
            return None;
        }
        diff.push_str(std::str::from_utf8(&output.stdout).ok()?);
        if diff.len() > 256 * 1024 {
            return None;
        }
    }
    (diff.len() <= 256 * 1024 && candidate_worktree_revision(binding).as_ref() == Some(version))
        .then(|| crate::redact_shell_output(&diff))
}

pub(crate) fn matter_worktree_validity(
    binding: &Value,
    identity: Option<&str>,
) -> (&'static str, Option<&'static str>) {
    let Some(path) = binding["worktreePath"].as_str().map(Path::new) else {
        return ("unavailable", Some("WORKTREE_BINDING_UNAVAILABLE"));
    };
    if !path.exists() {
        return ("unavailable", Some("WORKTREE_MISSING"));
    }
    if verify_binding(binding)
        && identity.is_none_or(|original| {
            peer_store::matter::matter_directory_identity(path).as_deref() == Some(original)
        })
    {
        ("available", None)
    } else {
        ("changed", Some("WORKTREE_IDENTITY_CHANGED"))
    }
}

/// Resolve a branch/commit only inside the original Git common directory.
pub(crate) fn matter_git_validity(
    binding: &Value,
    commit: Option<&str>,
    branch: bool,
) -> (&'static str, Option<&'static str>) {
    let Some(root) = binding["repoRoot"].as_str().map(Path::new) else {
        return ("unavailable", Some("GIT_REPOSITORY_UNAVAILABLE"));
    };
    if git_path(root, "--git-common-dir").as_deref()
        != binding["repoCommonDir"].as_str().map(Path::new)
        || binding["repoCommonDir"].is_null()
    {
        return ("changed", Some("GIT_REPOSITORY_IDENTITY_CHANGED"));
    }
    if branch {
        let branch = binding["taskBranch"].as_str().unwrap_or_default();
        let reference = format!("refs/heads/{branch}");
        let Some(tip) = resolve_commit(root, &reference) else {
            return ("unavailable", Some("GIT_BRANCH_MISSING"));
        };
        if commit.is_some_and(|expected| expected != tip) {
            return ("changed", Some("GIT_BRANCH_DRIFTED"));
        }
    } else if !commit.is_some_and(|commit| {
        valid_oid(commit) && resolve_commit(root, commit).as_deref() == Some(commit)
    }) {
        return ("unavailable", Some("GIT_COMMIT_MISSING"));
    }
    ("available", None)
}

pub(crate) fn matter_github_repository(binding: &Value, repo: &str) -> bool {
    let Some(root) = binding["repoRoot"].as_str().map(Path::new) else {
        return false;
    };
    if git_path(root, "--git-common-dir").as_deref()
        != binding["repoCommonDir"].as_str().map(Path::new)
        || binding["repoCommonDir"].is_null()
    {
        return false;
    }
    let Ok(remotes) = run_git(
        root,
        &["config", "--local", "--get-regexp", "^remote\\..*\\.url$"],
    ) else {
        return false;
    };
    remotes
        .lines()
        .filter_map(|line| line.split_once(' ').map(|(_, url)| url))
        .any(|url| {
            url.strip_prefix("https://github.com/")
                .or_else(|| url.strip_prefix("git@github.com:"))
                .map(|name| name.strip_suffix(".git").unwrap_or(name))
                .is_some_and(|name| name.eq_ignore_ascii_case(repo))
        })
}

pub(crate) fn matter_commit_diff(binding: &Value, base: &str, commit: &str) -> Option<String> {
    if !valid_oid(base) || matter_git_validity(binding, Some(commit), false).0 != "available" {
        return None;
    }
    let root = Path::new(binding["repoRoot"].as_str()?);
    if resolve_commit(root, base).as_deref()? != base {
        return None;
    }
    let diff = run_git(
        root,
        &["diff", "--no-ext-diff", "--no-textconv", base, commit, "--"],
    )
    .ok()?;
    (diff.len() <= 256 * 1024).then(|| crate::redact_shell_output(&diff))
}

pub(crate) fn collect_worktree_facts(
    binding: &Value,
) -> Option<peer_protocol::projection::WorktreeFacts> {
    if binding["executionIsolation"] != "worktree" || !verify_binding(binding) {
        return None;
    }
    let worktree_path = Path::new(binding["worktreePath"].as_str()?);
    let base_commit = binding["baselineCommit"]
        .as_str()
        .filter(|s| valid_oid(s))?
        .to_owned();
    let head_commit = resolve_commit(worktree_path, "HEAD").unwrap_or_else(|| base_commit.clone());
    let ahead_commits = if head_commit == base_commit {
        0
    } else {
        local_checkout_git(
            worktree_path,
            &[
                "rev-list",
                "--count",
                &format!("{base_commit}..{head_commit}"),
            ],
        )
        .ok()
        .and_then(|out| out.trim().parse::<u64>().ok())
        .unwrap_or(0)
    };
    let dirty = lifecycle::dirty_details(worktree_path).ok().flatten();
    let (dirty_count, untracked_count, unfinished_git_op, dirty_files) = match dirty {
        Some(d) => (
            d.modified_count,
            d.untracked_count,
            d.unfinished_git_op,
            d.files,
        ),
        None => (0, 0, None, Vec::new()),
    };
    let mut changed_set = std::collections::BTreeSet::new();
    let mut diff_stat = peer_protocol::projection::WorktreeDiffStat::default();
    if ahead_commits > 0
        && let Ok(numstat) = local_checkout_git(
            worktree_path,
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--numstat",
                &base_commit,
                &head_commit,
                "--",
            ],
        )
    {
        for line in numstat.lines() {
            let mut parts = line.splitn(3, '\t');
            let (Some(ins), Some(del), Some(path)) = (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            diff_stat.files += 1;
            if let Ok(n) = ins.parse::<u64>() {
                diff_stat.insertions += n;
            }
            if let Ok(n) = del.parse::<u64>() {
                diff_stat.deletions += n;
            }
            if !path.is_empty() {
                changed_set.insert(crate::redact_shell_output(path));
            }
        }
    }
    for file in dirty_files {
        changed_set.insert(file);
    }
    let changed_files = changed_set.into_iter().take(256).collect();
    Some(peer_protocol::projection::WorktreeFacts {
        base_commit,
        head_commit,
        ahead_commits,
        dirty_count,
        untracked_count,
        unfinished_git_op,
        changed_files,
        diff_stat,
    })
}

pub(crate) fn verify_target(home: &Path, workspace: &Path, binding: &Value) -> bool {
    let Ok(root) = workspace.canonicalize() else {
        return false;
    };
    if crate::global_bot::non_git_sandbox(home, &root) {
        return binding["effectiveIsolation"] == "none"
            && binding["executionRoot"]
                .as_str()
                .and_then(|p| Path::new(p).canonicalize().ok())
                .as_deref()
                == Some(root.as_path())
            && binding["repoKey"].is_null();
    }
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
    binding["effectiveIsolation"] == "none"
        && binding["executionRoot"]
            .as_str()
            .and_then(|p| Path::new(p).canonicalize().ok())
            .as_deref()
            == Some(root.as_path())
        && (binding["requestedIsolation"] != "auto"
            || !root_has_git(&root)
            || baseline(&root, None).is_err())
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

pub(crate) fn is_ancestor(repo: &Path, ancestor: &str, descendant: &str) -> bool {
    valid_oid(ancestor)
        && valid_oid(descendant)
        && (ancestor == descendant
            || run_git(repo, &["merge-base", "--is-ancestor", ancestor, descendant]).is_ok())
}

#[derive(Clone, Copy)]
pub(crate) enum Baseline<'a> {
    Named(Option<&'a str>),
    Frozen(&'a str),
    Handoff(&'a str),
    HandoffFrom {
        base: &'a str,
        head: &'a str,
        reference: Option<&'a str>,
    },
}

#[derive(Clone)]
pub struct GoalWorktreeAdapter {
    data_home: PathBuf,
    worktrees_root: PathBuf,
    management_locks: PathBuf,
    branch_prefix: String,
}

impl GoalWorktreeAdapter {
    pub fn collect_structured_diff(
        &self,
        worktree_path: &Path,
        base_sha: &str,
    ) -> StructuredWorktreeDiff {
        let _adapter = self;
        structured_diff::collect(worktree_path, base_sha)
    }

    pub fn new(data_home: impl AsRef<Path>, branch_prefix: Option<&str>) -> Self {
        let prefix = branch_prefix
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("PeerAgent");
        Self {
            data_home: data_home.as_ref().to_owned(),
            worktrees_root: data_home.as_ref().join("goal-plans").join("worktrees"),
            management_locks: data_home.as_ref().join("goal-plans").join("worktree-locks"),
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
        if crate::global_bot::non_git_sandbox(&self.data_home, &root) {
            return if requires_git || target.is_some() {
                reject(binding, "discovery", "git_not_repository", &[])
            } else {
                in_place_binding(isolation, &root)
            };
        }
        if !isolate && !requires_git && target.is_none() {
            return in_place_binding(isolation, &root);
        }
        if isolation == "auto"
            && !frozen_review
            && !requires_git
            && target.is_none()
            && !root_has_git(&root)
        {
            return in_place_binding(isolation, &root);
        }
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
        if let Err(error) = workbench::guard_path(
            &self.data_home,
            &repo.root,
            &repo.common_dir,
            target_branch.as_deref().unwrap_or_default(),
        ) {
            return reject(binding, "prepare", error.code, &[]);
        }
        let (reference, resolved, handoff_head) = match base {
            Baseline::Named(reference) => (
                reference.unwrap_or("HEAD"),
                baseline(&repo.root, reference),
                None,
            ),
            Baseline::Frozen(commit) | Baseline::Handoff(commit) => (
                commit,
                valid_oid(commit)
                    .then(|| resolve_commit(&repo.root, commit))
                    .flatten()
                    .ok_or("review_commit_unresolved"),
                None,
            ),
            Baseline::HandoffFrom {
                base: frozen_base,
                head,
                reference,
            } => {
                let resolved_base = valid_oid(frozen_base)
                    .then(|| resolve_commit(&repo.root, frozen_base))
                    .flatten()
                    .ok_or("review_commit_unresolved");
                let resolved_head = valid_oid(head)
                    .then(|| resolve_commit(&repo.root, head))
                    .flatten()
                    .ok_or("review_commit_unresolved");
                match (resolved_base, resolved_head) {
                    (Ok(base_sha), Ok(head_sha))
                        if is_ancestor(&repo.root, &base_sha, &head_sha) =>
                    {
                        let ref_label = reference
                            .filter(|r| safe_base_ref(r))
                            .unwrap_or(frozen_base);
                        let extra_head = (head_sha != base_sha).then_some(head_sha);
                        (ref_label, Ok(base_sha), extra_head)
                    }
                    _ => (frozen_base, Err("review_commit_unresolved"), None),
                }
            }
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
        if let Some(head_sha) = handoff_head {
            binding["handoffCommit"] = json!(head_sha);
        }
        binding["targetBranch"] = if frozen_review {
            Value::Null
        } else {
            json!(target_branch)
        };
        binding["mainTreeDirty"] = json!(dirty);
        if binding["targetBranch"].is_string() {
            let tip = json!(resolve_commit(&repo.root, "HEAD"));
            if let (Some(base), Some(target)) = (binding["baseCommit"].as_str(), tip.as_str())
                && base != target
                && let Ok(common) = local_checkout_git(&repo.root, &["merge-base", base, target])
            {
                binding["baseDiverged"] = json!(common != base && common != target);
            }
            binding["targetTip"] = tip.clone();
            binding["expectedTargetTip"] = tip;
        }
        if isolate {
            let slug = safe_segment(slug, "task").replace('.', "-");
            let branch = format!(
                "{}/task/{slug}-{}",
                self.branch_prefix,
                task_branch_suffix(plan_id)
            );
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
        let start = binding["handoffCommit"]
            .as_str()
            .filter(|s| valid_oid(s))
            .unwrap_or(base);
        if git_path(repo, "--show-toplevel").as_deref() != Some(repo)
            || git_path(repo, "--git-common-dir").as_deref() != Some(common)
        {
            return Err(invalid);
        }
        let _management = self
            .common_lock(common)
            .map_err(|error| ("prepare", error.code))?;
        let path = self.worktree_dir(plan_id);
        workbench::guard_path(&self.data_home, &path, common, branch)
            .map_err(|e| ("prepare", e.code))?;
        self.with_management_claim(
            WorktreeResourceAction::Prepare,
            plan_id,
            &path,
            repo,
            Some(branch),
            &[],
            |claim| {
                if git_path(repo, "--show-toplevel").as_deref() != Some(repo)
                    || git_path(repo, "--git-common-dir").as_deref() != Some(common)
                {
                    return Err(ProjectError::code(invalid.1));
                }
                self.materialize_claimed(
                    &path,
                    (repo, common, branch, base, start),
                    reuse_only,
                    claim,
                )
            },
        )
        .map_err(|error| match error.code {
            "execution_resource_waiting" => ("resource_wait", error.code),
            "worktree_identity_mismatch" => invalid,
            _ => ("prepare", error.code),
        })
    }

    fn materialize_claimed(
        &self,
        path: &Path,
        binding: (&Path, &Path, &str, &str, &str),
        reuse_only: bool,
        claim: &mut ManagementClaim,
    ) -> Result<PathBuf, ProjectError> {
        let (repo, common, branch, base, start) = binding;
        let invalid = ProjectError::code("worktree_identity_mismatch");
        let io_error = || ProjectError::code("worktree_io_error");
        let parent = path.parent().ok_or_else(|| invalid.clone())?;
        fs::create_dir_all(&self.worktrees_root).map_err(|_| io_error())?;
        let managed = self.worktrees_root.canonicalize().map_err(|_| io_error())?;
        match fs::create_dir(parent) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(_) => return Err(io_error()),
        }
        let canonical_parent = parent.canonicalize().map_err(|_| io_error())?;
        if canonical_parent != managed.join(parent.file_name().ok_or_else(|| invalid.clone())?) {
            return Err(invalid);
        }
        let path = canonical_parent.join(path.file_name().ok_or_else(|| invalid.clone())?);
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
            Err(_) => return Err(io_error()),
        }
        if reuse_only {
            return Err(invalid);
        }
        if recovery::branch_tip(repo, branch)
            .map_err(|_| ProjectError::code("git_preparation_failed"))?
            .is_some()
        {
            return Err(ProjectError::code("task_branch_conflict"));
        }
        let path_arg = git_path_arg(&path).ok_or_else(io_error)?;
        let checkout = ["worktree", "add", "-b", branch, &path_arg, start];
        let overrides = local_checkout_overrides(repo, &checkout)?;
        let args = overrides
            .iter()
            .flat_map(|key| ["-c", key.as_str()])
            .chain(checkout)
            .collect::<Vec<_>>();
        claim.dispatch(WorktreeOperationIntent::Prepare {
            base: start.into(),
            target_branch: String::new(),
        })?;
        claim
            .run_git(repo, &args)
            .map_err(|_| ProjectError::code("git_preparation_failed"))?;
        if !verify_worktree(&path, repo, common, branch, base)
            || resolve_commit(&path, "HEAD").as_deref() != Some(start)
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
        let field =
            |key| {
                binding[key].as_str().ok_or_else(|| {
                    match binding["isolationDiagnostic"]["reasonCode"].as_str() {
                        Some("execution_resource_waiting") => {
                            ProjectError::code("execution_resource_waiting")
                        }
                        Some("execution_outcome_unknown") => {
                            ProjectError::code("execution_outcome_unknown")
                        }
                        _ => ProjectError::code("GIT_ERROR"),
                    }
                })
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
    #[cfg(test)]
    fn handoff_merge(&self, handle: &WorktreeHandle) -> Result<HandoffOutcome, ProjectError> {
        self.handoff_bound(handle, &handle.baseline_commit)
    }

    #[cfg(test)]
    fn handoff_bound(
        &self,
        handle: &WorktreeHandle,
        expected_tip: &str,
    ) -> Result<HandoffOutcome, ProjectError> {
        self.with_management_claim(
            WorktreeResourceAction::Handoff,
            &handle.branch,
            &handle.repository_root,
            &handle.repository_root,
            Some(&handle.target_branch),
            &[&handle.worktree_path],
            |claim| Self::merge_claimed(handle, expected_tip, claim),
        )
    }

    #[cfg(test)]
    fn merge_claimed(
        handle: &WorktreeHandle,
        expected_tip: &str,
        claim: &mut ManagementClaim,
    ) -> Result<HandoffOutcome, ProjectError> {
        if handle.target_branch.is_empty() {
            return Ok(HandoffOutcome::Stopped {
                diagnostics: Value::Null,
                reason: "target_branch_unbound",
                detail: "a named target branch is required".to_owned(),
            });
        }
        if let Some(WorktreeOperationIntent::Handoff { before, incoming }) = &claim.completed
            && let Some(commit_sha) = recovery::handoff_commit(
                &handle.repository_root,
                &handle.target_branch,
                before,
                incoming,
            )?
        {
            return Ok(HandoffOutcome::Merged { commit_sha });
        }
        if !verify_handle(handle) {
            return Err(ProjectError::code("WORKTREE_BINDING_CHANGED"));
        }
        let wt_dirty = local_checkout_git(&handle.worktree_path, &["status", "--porcelain"])?;
        if !wt_dirty.is_empty() {
            return Ok(HandoffOutcome::Stopped {
                diagnostics: Value::Null,
                reason: "worktree_dirty",
                detail: "task worktree has uncommitted changes".to_owned(),
            });
        }
        let task_head = run_git(&handle.worktree_path, &["rev-parse", "HEAD"])?;
        if task_head == handle.baseline_commit {
            return Ok(HandoffOutcome::NothingToMerge);
        }
        let target_dirty = local_checkout_git(&handle.repository_root, &["status", "--porcelain"])?;
        if !target_dirty.is_empty() || recovery::merge_pending(&handle.repository_root)? {
            return Ok(HandoffOutcome::Stopped {
                diagnostics: Value::Null,
                reason: "target_workspace_dirty",
                detail: "target workspace has uncommitted changes".to_owned(),
            });
        }
        let current_branch = run_git(
            &handle.repository_root,
            &["symbolic-ref", "--short", "HEAD"],
        )
        .unwrap_or_default();
        if current_branch != handle.target_branch {
            return Ok(HandoffOutcome::Stopped {
                diagnostics: Value::Null,
                reason: "target_branch_changed",
                detail: format!(
                    "expected branch {}, currently on {}",
                    handle.target_branch, current_branch
                ),
            });
        }
        let before = run_git(&handle.repository_root, &["rev-parse", "HEAD"])?;
        if before == task_head {
            return Ok(HandoffOutcome::Merged { commit_sha: before });
        }
        if before != expected_tip {
            return Ok(HandoffOutcome::Stopped {
                diagnostics: Value::Null,
                reason: "target_tip_changed",
                detail: "target tip no longer matches the bound target".into(),
            });
        }
        run_git(
            &handle.worktree_path,
            &[
                "merge-base",
                "--is-ancestor",
                &handle.baseline_commit,
                &task_head,
            ],
        )?;
        claim.dispatch(WorktreeOperationIntent::Handoff {
            before: before.clone(),
            incoming: task_head.clone(),
        })?;
        match claim.checkout_git(&handle.repository_root, &["merge", "--no-edit", &task_head]) {
            Ok(_) => {
                let sha = run_git(&handle.repository_root, &["rev-parse", "HEAD"])?;
                run_git(
                    &handle.repository_root,
                    &["merge-base", "--is-ancestor", &task_head, &sha],
                )?;
                Ok(HandoffOutcome::Merged { commit_sha: sha })
            }
            Err(err) => {
                if !claim.stopped {
                    return Err(err);
                }
                if recovery::merge_pending(&handle.repository_root)? {
                    if run_git(
                        &handle.repository_root,
                        &["rev-parse", "--verify", "MERGE_HEAD"],
                    )? != task_head
                    {
                        return Err(ProjectError::new("execution_outcome_unknown", err.detail));
                    }
                    claim.checkout_git(&handle.repository_root, &["merge", "--abort"])?;
                }
                if run_git(&handle.repository_root, &["rev-parse", "HEAD"])? != before
                    || !local_checkout_git(&handle.repository_root, &["status", "--porcelain"])?
                        .is_empty()
                    || recovery::merge_pending(&handle.repository_root)?
                {
                    return Err(ProjectError::new("execution_outcome_unknown", err.detail));
                }
                Ok(HandoffOutcome::Stopped {
                    diagnostics: Value::Null,
                    reason: "merge_conflict",
                    detail: "Git reported a merge conflict.".into(),
                })
            }
        }
    }

    /// Remove worktree only if clean; dirty worktrees are preserved for recovery.
    #[cfg(test)]
    fn cleanup_if_clean(&self, handle: &WorktreeHandle) -> Result<bool, ProjectError> {
        self.with_management_claim(
            WorktreeResourceAction::Cleanup,
            &handle.branch,
            &handle.worktree_path,
            &handle.repository_root,
            Some(&handle.branch),
            &[],
            |claim| {
                if !handle
                    .worktree_path
                    .try_exists()
                    .map_err(|error| ProjectError::new("IO_ERROR", error.to_string()))?
                {
                    return if recovery::registered_worktree(
                        &handle.worktree_path,
                        &handle.repository_root,
                    )? {
                        Err(ProjectError::code("WORKTREE_BINDING_CHANGED"))
                    } else {
                        Ok(true)
                    };
                }
                if !verify_handle(handle) {
                    return Err(ProjectError::code("WORKTREE_BINDING_CHANGED"));
                }
                if !local_checkout_git(&handle.worktree_path, &["status", "--porcelain"])?
                    .is_empty()
                {
                    return Ok(false);
                }
                let before = run_git(&handle.worktree_path, &["rev-parse", "HEAD"])?;
                claim.dispatch(WorktreeOperationIntent::Cleanup { before })?;
                let path = git_path_arg(&handle.worktree_path)
                    .ok_or_else(|| ProjectError::code("GIT_INVALID_OUTPUT"))?;
                claim.checkout_git(&handle.repository_root, &["worktree", "remove", &path])?;
                if recovery::path_present(&handle.worktree_path)?
                    || recovery::registered_worktree(
                        &handle.worktree_path,
                        &handle.repository_root,
                    )?
                {
                    return Err(ProjectError::code("execution_outcome_unknown"));
                }
                Ok(true)
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn with_management_claim<T>(
        &self,
        action: WorktreeResourceAction,
        operation: &str,
        checkout: &Path,
        repository: &Path,
        branch: Option<&str>,
        additional: &[&Path],
        run: impl FnOnce(&mut ManagementClaim) -> Result<T, ProjectError>,
    ) -> Result<T, ProjectError> {
        let common = peer_store::git_common_dir(repository)
            .map_err(resource_error)?
            .ok_or_else(|| ProjectError::code("WORKTREE_COMMON_DIR_UNAVAILABLE"))?;
        let reported = run_git(repository, &["rev-parse", "--git-common-dir"])?;
        if repository.join(reported).canonicalize().ok().as_ref() != Some(&common) {
            return Err(ProjectError::code("WORKTREE_COMMON_DIR_CHANGED"));
        }
        let common = scope_path(&common)?;
        let canonical_checkout = recovery::checkout_path(checkout)?;
        let mut scopes = vec![
            ExecutionResourceScope::Directory {
                path: canonical_checkout.clone(),
            },
            ExecutionResourceScope::GitCommonDir {
                path: common.clone(),
            },
        ];
        for path in additional {
            scopes.push(ExecutionResourceScope::Directory {
                path: scope_path(path)?,
            });
        }
        let owner = ExecutionResourceOwner::WorktreeManagement {
            action,
            operation_id: operation.into(),
            checkout: canonical_checkout,
            repo_common_dir: common,
            branch: branch
                .filter(|branch| !branch.is_empty())
                .map(str::to_owned),
            host_epoch: uuid::Uuid::new_v4().to_string(),
        };
        let mut store =
            ExecutionResourceStore::open_or_initialize(&self.data_home).map_err(resource_error)?;
        let _completed = recovery::reconcile(&mut store, &owner, checkout, repository, branch)?;
        let token = match store
            .acquire_owned(owner, &scopes, None, &now_iso())
            .map_err(resource_error)?
        {
            ResourceAcquire::Acquired(claim) => claim,
            ResourceAcquire::Blocked(blocker) => {
                return Err(ProjectError::new(
                    "execution_resource_waiting",
                    blocker.code,
                ));
            }
        };
        let mut claim = ManagementClaim {
            store,
            token,
            dispatched: false,
            stopped: true,
            #[cfg(test)]
            completed: _completed,
        };
        match run(&mut claim) {
            Err(error) if claim.dispatched => {
                if claim.stopped {
                    claim
                        .store
                        .retain_stopped_worktree(&claim.token, &now_iso())
                } else {
                    claim.store.retain_owned_unknown(&claim.token, &now_iso())
                }
                .map_err(resource_error)?;
                Err(ProjectError::new("execution_outcome_unknown", error.detail))
            }
            result => {
                claim
                    .store
                    .finish_owned(&claim.token, &now_iso())
                    .map_err(resource_error)?;
                result
            }
        }
    }
}

fn scope_path(path: &Path) -> Result<String, ProjectError> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| ProjectError::code("WORKTREE_PATH_INVALID"))
}

fn resource_error(error: peer_store::ResourceError) -> ProjectError {
    ProjectError::code(error.code())
}

struct ManagementClaim {
    store: ExecutionResourceStore,
    token: OwnedResourceClaim,
    dispatched: bool,
    stopped: bool,
    #[cfg(test)]
    completed: Option<WorktreeOperationIntent>,
}
impl ManagementClaim {
    fn dispatch(&mut self, intent: WorktreeOperationIntent) -> Result<(), ProjectError> {
        self.store
            .dispatch_worktree(&self.token, intent, &now_iso())
            .map_err(resource_error)?;
        self.dispatched = true;
        Ok(())
    }

    #[cfg(test)]
    fn checkout_git(&mut self, cwd: &Path, args: &[&str]) -> Result<String, ProjectError> {
        let overrides = local_checkout_overrides(cwd, args)?;
        let prefix = overrides.iter().flat_map(|key| ["-c", key.as_str()]);
        self.run_git(cwd, &prefix.chain(args.iter().copied()).collect::<Vec<_>>())
    }

    fn run_git(&mut self, cwd: &Path, args: &[&str]) -> Result<String, ProjectError> {
        self.store
            .admit_owned(&self.token)
            .map_err(resource_error)?;
        self.stopped = false;
        let output = git_output(cwd, args).map_err(git_io_error)?;
        self.stopped = true;
        git_result(output)
    }
}

#[cfg(test)]
fn verify_handle(handle: &WorktreeHandle) -> bool {
    git_path(&handle.repository_root, "--git-common-dir").is_some_and(|common| {
        verify_worktree(
            &handle.worktree_path,
            &handle.repository_root,
            &common,
            &handle.branch,
            &handle.baseline_commit,
        )
    })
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

        let task = adapter.delivery_snapshot(&handle, None).unwrap().unwrap();
        let merge = adapter
            .plan_merge(&handle, &handle.baseline_commit, &task.task_head)
            .unwrap()
            .unwrap();
        let merged = adapter.merge(&handle, &merge);
        assert!(matches!(merged, HandoffOutcome::Merged { .. }));
        assert!(repo.join("new.txt").exists());
        let cleanup = adapter.plan_cleanup(&handle, false).unwrap().unwrap();
        assert!(adapter.cleanup(&handle, &cleanup).unwrap());
    }
    #[test]
    fn management_entries_compete_with_checkout_and_common_dir_claims() {
        let dir = tempdir().unwrap();
        let repo = dir.path().join("repo");
        let home = dir.path().join("home");
        fs::create_dir(&repo).unwrap();
        run_git(&repo, &["init", "-b", "main"]).unwrap();
        run_git(
            &repo,
            &[
                "-c",
                "user.email=peer@example.test",
                "-c",
                "user.name=Peer",
                "commit",
                "--allow-empty",
                "-m",
                "base",
            ],
        )
        .unwrap();
        let adapter = GoalWorktreeAdapter::new(&home, None);
        let mut ledger = ExecutionResourceStore::open_or_initialize(&home).unwrap();
        let hold = |store: &mut ExecutionResourceStore, scope| {
            let ResourceAcquire::Acquired(claim) = store
                .acquire_owned(
                    ExecutionResourceOwner::DirectTurn {
                        workspace_id: "other-workspace".into(),
                        conversation_id: "bot".into(),
                        turn_id: "turn".into(),
                        tool_call_id: "call".into(),
                        host_epoch: "epoch".into(),
                    },
                    &[scope],
                    None,
                    &now_iso(),
                )
                .unwrap()
            else {
                panic!("a free resource");
            };
            claim
        };
        let claim = hold(
            &mut ledger,
            ExecutionResourceScope::GitCommonDir {
                path: scope_path(&peer_store::git_common_dir(&repo).unwrap().unwrap()).unwrap(),
            },
        );
        let denied = adapter.prepare("plan-guarded", &repo, None).unwrap_err();
        assert_eq!(denied.code, "execution_resource_waiting");
        assert!(!adapter.worktree_dir("plan-guarded").exists());
        ledger.finish_owned(&claim, &now_iso()).unwrap();
        let tree = adapter.prepare("plan-guarded", &repo, None).unwrap();

        let claim = hold(
            &mut ledger,
            peer_store::checkout_write_scope(&repo).unwrap(),
        );
        assert_eq!(
            adapter.handoff_merge(&tree).unwrap_err().code,
            "execution_resource_waiting"
        );
        ledger.finish_owned(&claim, &now_iso()).unwrap();
        let claim = hold(
            &mut ledger,
            peer_store::checkout_write_scope(&tree.worktree_path).unwrap(),
        );
        assert_eq!(
            adapter.cleanup_if_clean(&tree).unwrap_err().code,
            "execution_resource_waiting"
        );
        assert!(tree.worktree_path.exists());
        ledger.finish_owned(&claim, &now_iso()).unwrap();
        assert!(adapter.cleanup_if_clean(&tree).unwrap());
    }

    #[test]
    fn management_retry_reconciles_stopped_git_from_physical_state() {
        let dir = tempdir().unwrap();
        let repo = dir.path().join("repo");
        let home = dir.path().join("home");
        fs::create_dir(&repo).unwrap();
        run_git(&repo, &["init", "-b", "main"]).unwrap();
        run_git(&repo, &["config", "user.email", "peer@example.test"]).unwrap();
        run_git(&repo, &["config", "user.name", "Peer"]).unwrap();
        run_git(&repo, &["commit", "--allow-empty", "-m", "base"]).unwrap();
        let adapter = GoalWorktreeAdapter::new(&home, None);
        let base = run_git(&repo, &["rev-parse", "HEAD"]).unwrap();
        let retries = adapter.worktree_dir("retry");
        let retry_binding = adapter.bind(
            "retry",
            &repo,
            "retry",
            "worktree",
            None,
            Baseline::Frozen(&base),
        );
        let retry_branch = retry_binding["taskBranch"].as_str().unwrap();
        let err = adapter
            .with_management_claim(
                WorktreeResourceAction::Prepare,
                "retry",
                &retries,
                &repo,
                Some(retry_branch),
                &[],
                |claim| {
                    claim.dispatch(WorktreeOperationIntent::Prepare {
                        base: base.clone(),
                        target_branch: String::new(),
                    })?;
                    claim.run_git(
                        &repo,
                        &[
                            "worktree",
                            "add",
                            "-b",
                            retry_branch,
                            &git_path_arg(&retries).unwrap(),
                            "test-no-such-commit",
                        ],
                    )
                },
            )
            .unwrap_err();
        assert_eq!(err.code, "execution_outcome_unknown");
        assert!(!retries.exists());
        let retry = adapter
            .prepare_frozen_review("retry", &repo, &base)
            .unwrap();
        assert!(adapter.cleanup_if_clean(&retry).unwrap());

        let checkout = adapter.worktree_dir("review");
        let binding = adapter.bind(
            "review",
            &repo,
            "review",
            "worktree",
            None,
            Baseline::Frozen(&base),
        );
        let branch = binding["taskBranch"].as_str().unwrap();
        let err = adapter
            .with_management_claim(
                WorktreeResourceAction::Prepare,
                "review",
                &checkout,
                &repo,
                Some(branch),
                &[],
                |claim| -> Result<(), ProjectError> {
                    claim.dispatch(WorktreeOperationIntent::Prepare {
                        base: base.clone(),
                        target_branch: String::new(),
                    })?;
                    fs::create_dir_all(checkout.parent().unwrap()).unwrap();
                    claim.run_git(
                        &repo,
                        &[
                            "worktree",
                            "add",
                            "-b",
                            branch,
                            &git_path_arg(&checkout).unwrap(),
                            &base,
                        ],
                    )?;
                    Err(ProjectError::code("test_interrupted_after_git"))
                },
            )
            .unwrap_err();
        assert_eq!(err.code, "execution_outcome_unknown");
        assert_eq!(
            adapter
                .prepare("different-operation", &repo, None)
                .unwrap_err()
                .code,
            "execution_resource_waiting"
        );
        let handle = adapter
            .prepare_frozen_review("review", &repo, &base)
            .unwrap();
        assert_eq!(handle.baseline_commit, base);

        let err = adapter
            .with_management_claim(
                WorktreeResourceAction::Cleanup,
                &handle.branch,
                &checkout,
                &repo,
                Some(branch),
                &[],
                |claim| -> Result<(), ProjectError> {
                    claim.dispatch(WorktreeOperationIntent::Cleanup {
                        before: base.clone(),
                    })?;
                    claim.run_git(
                        &repo,
                        &["worktree", "remove", &git_path_arg(&checkout).unwrap()],
                    )?;
                    Err(ProjectError::code("test_interrupted_after_git"))
                },
            )
            .unwrap_err();
        assert_eq!(err.code, "execution_outcome_unknown");
        assert!(adapter.cleanup_if_clean(&handle).unwrap());

        let handle = adapter.prepare("handoff", &repo, None).unwrap();
        run_git(
            &handle.worktree_path,
            &["commit", "--allow-empty", "-m", "task"],
        )
        .unwrap();
        let incoming = run_git(&handle.worktree_path, &["rev-parse", "HEAD"]).unwrap();
        let err = adapter
            .with_management_claim(
                WorktreeResourceAction::Handoff,
                &handle.branch,
                &repo,
                &repo,
                Some("main"),
                &[&handle.worktree_path],
                |claim| -> Result<(), ProjectError> {
                    claim.dispatch(WorktreeOperationIntent::Handoff {
                        before: base.clone(),
                        incoming: incoming.clone(),
                    })?;
                    claim.run_git(&repo, &["merge", "--no-ff", "--no-edit", &incoming])?;
                    Err(ProjectError::code("test_interrupted_after_git"))
                },
            )
            .unwrap_err();
        assert_eq!(err.code, "execution_outcome_unknown");

        // A stopped merge alone cannot justify reopening the target.
        let untracked = repo.join("needs-repair.txt");
        fs::write(&untracked, "ambiguous state").unwrap();
        assert_eq!(
            adapter.handoff_merge(&handle).unwrap_err().code,
            "execution_outcome_unknown"
        );
        fs::remove_file(untracked).unwrap();
        let tip = run_git(&repo, &["rev-parse", "HEAD"]).unwrap();
        assert_ne!(tip, incoming);
        assert_eq!(
            adapter.handoff_merge(&handle).unwrap(),
            HandoffOutcome::Merged { commit_sha: tip }
        );
        assert!(adapter.cleanup_if_clean(&handle).unwrap());
    }
}

//! Host-authoritative `VerifiedSiblingWorktreeSet` derivation (ADR 173 §5.2).
//!
//! Only the host derives this set from `git worktree list --porcelain -z` and
//! `MatterStore` ownership verification. Model input can never add a root.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    process::Command,
};

/// Parse `#<number>` and `plan-matter-...` / `matter-...` references from task
/// text (goal, follow-up prompt, or specification). References only trigger a
/// host-side ownership check in `MatterService`; they never grant access by themselves.
pub(crate) fn extract_referenced_matter_tokens(texts: &[&str]) -> Vec<String> {
    let mut refs = BTreeSet::new();
    for text in texts {
        let bytes = text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'#' {
                let prev_ok = i == 0
                    || !matches!(bytes[i - 1], b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-');
                let mut j = i + 1;
                while j < bytes.len() && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                if prev_ok && j > i + 1 && j - (i + 1) <= 9 {
                    let num = &text[i..j];
                    refs.insert(num.to_owned());
                    i = j;
                    continue;
                }
            }
            i += 1;
        }
        for token in text.split(|c: char| {
            c.is_whitespace() || matches!(c, ',' | ';' | ')' | '(' | ']' | '[' | '"' | '\'' | '`')
        }) {
            let trimmed = token.trim_matches(|c: char| matches!(c, '.' | ':' | '/'));
            if (trimmed.starts_with("matter-") || trimmed.starts_with("plan-matter-"))
                && trimmed.len() <= 128
            {
                let id = trimmed.strip_prefix("plan-").unwrap_or(trimmed);
                if id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                {
                    refs.insert(id.to_owned());
                }
            } else if is_uuid_token(trimmed) {
                refs.insert(trimmed.to_owned());
            }
        }
    }
    refs.into_iter().collect()
}

fn is_uuid_token(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(i, b)| match i {
        8 | 13 | 18 | 23 => *b == b'-',
        _ => b.is_ascii_hexdigit(),
    })
}

fn sterile_git_output(cwd: &Path, args: &[&str]) -> Option<String> {
    let git_bin = if cfg!(target_os = "macos")
        && Path::new("/Library/Developer/CommandLineTools/usr/bin/git").is_file()
    {
        "/Library/Developer/CommandLineTools/usr/bin/git"
    } else if cfg!(unix) && Path::new("/usr/bin/git").is_file() {
        "/usr/bin/git"
    } else {
        "git"
    };
    let output = Command::new(git_bin)
        .args([
            "--no-pager",
            "--no-optional-locks",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
            "-c",
            "gc.auto=0",
        ])
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin")
        .env("LANG", "C")
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

/// A lead may review its own retained task checkouts even when the new
/// message contains no task number. Read only the workspace's registered run
/// resources. No directory scan, prompt parsing or implicit write scope.
pub(crate) fn resolve_lead_worktrees(
    home: &Path,
    scope: &str,
    owner: &str,
    workspace: &Path,
) -> Vec<PathBuf> {
    use peer_store::matter::{MATTER_DATABASE, v10::MatterKernelV10};
    if !home.join(MATTER_DATABASE).is_file() {
        return vec![];
    }
    let candidates = MatterKernelV10::open_live_readonly(home)
        .and_then(|store| store.owned_worktree_bindings(scope, owner));
    match candidates {
        Ok(trees) => verified_lead_trees(home, workspace, trees),
        Err(_) => {
            eprintln!("peer: managed_worktree_read_scope_unavailable");
            vec![]
        }
    }
}

fn verified_lead_trees(
    home: &Path,
    workspace: &Path,
    trees: Vec<peer_store::matter::v10::ManagedWorktreeBinding>,
) -> Vec<PathBuf> {
    let (Ok(home), Ok(workspace)) = (home.canonicalize(), workspace.canonicalize()) else {
        return vec![];
    };
    let parent = home.join("goal-plans/worktrees");
    let mut by_repo = BTreeMap::<PathBuf, BTreeSet<PathBuf>>::new();
    for binding in trees {
        let tree = binding.worktree;
        if !tree
            .strip_prefix(&parent)
            .is_ok_and(|p| p.components().count() >= 2)
            || tree.canonicalize().as_ref().ok() != Some(&tree)
            || !tree
                .join(".git")
                .symlink_metadata()
                .is_ok_and(|m| m.is_file())
        {
            continue;
        }
        let Some(git) = peer_policy::resolve_git_shim_paths(&tree, None) else {
            continue;
        };
        let Some(repo) = git.common_git_dir.parent() else {
            continue;
        };
        // A project may contain several repositories. The physical common
        // directory, not the process cwd, identifies the repository.
        if repo != binding.repo_root
            || git.common_git_dir != binding.repo_common_dir
            || !repo.starts_with(&workspace)
            || repo.starts_with(&home)
            || git.common_git_dir != repo.join(".git")
            || git.worktree_git_dir.parent() != Some(git.common_git_dir.join("worktrees").as_path())
            || !registered_checkout(&git.worktree_git_dir, &tree)
        {
            continue;
        }
        by_repo.entry(repo.to_owned()).or_default().insert(tree);
    }
    let mut verified = Vec::new();
    for (repo, mut owned) in by_repo {
        let Some(list) = sterile_git_output(&repo, &["worktree", "list", "--porcelain", "-z"])
        else {
            continue;
        };
        for path in list
            .split('\0')
            .filter_map(|line| line.strip_prefix("worktree "))
        {
            if let Some(tree) = owned.take(Path::new(path)) {
                verified.push(tree);
            }
        }
    }
    verified
}

/// Git records the path to the checkout's .git file in the registration.
/// A stale directory or a .git file copied from another checkout is not proof.
fn registered_checkout(git_dir: &Path, tree: &Path) -> bool {
    let backref = git_dir.join("gitdir");
    backref.symlink_metadata().is_ok_and(|m| m.is_file())
        && std::fs::read_to_string(backref)
            .ok()
            .and_then(|raw| git_dir.join(raw.trim_end()).canonicalize().ok())
            .is_some_and(|path| path == tree.join(".git"))
}

fn resolve_authorized_managed_worktrees(
    data_home: &Path,
    workspace_id: &str,
    common_git_dir: &Path,
    referenced_tokens: &[String],
    workspace_plans: &[serde_json::Value],
) -> BTreeSet<PathBuf> {
    let mut allowed = BTreeSet::new();
    if referenced_tokens.is_empty() || workspace_plans.is_empty() {
        return allowed;
    }
    let service = crate::matter::MatterService::new(data_home);
    let mut matter_ids = BTreeSet::new();
    for token in referenced_tokens {
        if let Ok(id) = service.resolve_matter_id(workspace_id, token) {
            matter_ids.insert(id);
        }
    }
    if matter_ids.is_empty() {
        return allowed;
    }
    let Ok(canon_wt_parent) = data_home.join("goal-plans/worktrees").canonicalize() else {
        return allowed;
    };
    for plan in workspace_plans {
        let Some(matter_id) = plan["delegationOrigin"]["matterId"].as_str() else {
            continue;
        };
        if !matter_ids.contains(matter_id) {
            continue;
        }
        let Some(raw_wt) = plan["deliveryBinding"]["worktreePath"].as_str() else {
            continue;
        };
        let Ok(canon_wt) = Path::new(raw_wt).canonicalize() else {
            continue;
        };
        if !canon_wt.is_dir() || !canon_wt.starts_with(&canon_wt_parent) {
            continue;
        }
        if let Some(paths) = peer_policy::resolve_git_shim_paths(&canon_wt, None)
            && paths.common_git_dir == common_git_dir
        {
            allowed.insert(canon_wt);
        }
    }
    allowed
}

/// Derive the authoritative read-only `VerifiedSiblingWorktreeSet` for one
/// Worker launch (`read_only == true` or `false`):
/// - Non-`data_home` linked worktrees sharing the exact same `common_git_dir`
///   are added automatically as read-only roots.
/// - Managed worktrees under `<data_home>/goal-plans/worktrees/` are denied by
///   default and added ONLY when the task explicitly references a same-Bot
///   Matter whose host-verified `deliveryBinding.worktreePath` matches that
///   exact worktree and `common_git_dir`.
/// - `origin_workspace` (when provided and non-sensitive) is also included.
pub(crate) fn resolve_verified_sibling_worktrees(
    data_home: &Path,
    workspace_id: &str,
    cwd: &Path,
    origin_workspace: Option<&Path>,
    referenced_texts: &[&str],
    workspace_plans: &[serde_json::Value],
) -> Vec<PathBuf> {
    let mut roots = BTreeSet::new();
    let canon_home = data_home
        .canonicalize()
        .unwrap_or_else(|_| data_home.to_path_buf());
    let canon_cwd = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());

    if let Some(origin) = origin_workspace
        && let Ok(canon_origin) = origin.canonicalize()
        && canon_origin.is_dir()
        && !canon_origin.starts_with(&canon_home)
        && peer_policy::classify_path(&canon_origin).is_allowed()
    {
        roots.insert(canon_origin);
    }

    let seed_paths = [Some(canon_cwd.as_path()), origin_workspace]
        .into_iter()
        .flatten();
    let mut seen_common = BTreeSet::new();
    let referenced_tokens = extract_referenced_matter_tokens(referenced_texts);

    for seed in seed_paths {
        let Ok(canon_seed) = seed.canonicalize() else {
            continue;
        };
        if !canon_seed.is_dir() {
            continue;
        }
        let Some(seed_git) = peer_policy::resolve_git_shim_paths(&canon_seed, None) else {
            continue;
        };
        if !seen_common.insert(seed_git.common_git_dir.clone()) {
            continue;
        }
        let authorized_managed = resolve_authorized_managed_worktrees(
            &canon_home,
            workspace_id,
            &seed_git.common_git_dir,
            &referenced_tokens,
            workspace_plans,
        );
        let Some(stdout) =
            sterile_git_output(&canon_seed, &["worktree", "list", "--porcelain", "-z"])
        else {
            continue;
        };
        for field in stdout.split('\0') {
            let Some(raw_wt) = field.strip_prefix("worktree ") else {
                continue;
            };
            let Ok(canon_wt) = Path::new(raw_wt).canonicalize() else {
                continue;
            };
            if !canon_wt.is_dir() {
                continue;
            }
            // Confirm bi-directionally that this worktree's own `.git` points
            // to the exact same `common_git_dir`.
            let Some(wt_git) = peer_policy::resolve_git_shim_paths(&canon_wt, None) else {
                continue;
            };
            if wt_git.common_git_dir != seed_git.common_git_dir {
                continue;
            }
            if canon_wt.starts_with(&canon_home) {
                if authorized_managed.contains(&canon_wt) {
                    roots.insert(canon_wt);
                }
            } else if peer_policy::classify_path(&canon_wt).is_allowed() {
                roots.insert(canon_wt);
            }
        }
    }

    // Never include `data_home` itself or non-worktree data_home subdirs.
    let wt_parent = canon_home.join("goal-plans/worktrees");
    roots
        .into_iter()
        .filter(|root| !root.starts_with(&canon_home) || root.starts_with(&wt_parent))
        .collect()
}

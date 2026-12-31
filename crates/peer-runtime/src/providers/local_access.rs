//! Lexical checks precede any resolution. Handles still have to be opened
//! component-by-component without following links by the consuming provider.
use super::*;

pub fn target_action(capability: &str) -> peer_policy::PathAction {
    match capability {
        "local.file.list" | "local.peer_control.workspace_list" => {
            peer_policy::PathAction::Metadata
        }
        _ => peer_policy::PathAction::Contents,
    }
}

pub(crate) fn ordinary_read(capability: &str) -> bool {
    matches!(
        capability,
        "local.file.read"
            | "local.file.list"
            | "local.file.search"
            | "local.search.aggregate"
            | "local.git.query"
            | "local.image.read"
            | "local.peer_control.workspace_read"
            | "local.peer_control.workspace_list"
            | "local.peer_control.workspace_search"
            | "local.peer_control.git_query"
    )
}

pub(crate) fn local(path: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    for alias in ["/tmp", "/var"] {
        if let Ok(rest) = path.strip_prefix(alias) {
            return Path::new("/private").join(&alias[1..]).join(rest);
        }
    }
    path.to_owned()
}

pub(crate) fn private(path: &Path, home: &Path) -> bool {
    private_for(path, home, peer_policy::PathAction::Contents)
}

pub(super) fn private_for(path: &Path, home: &Path, action: peer_policy::PathAction) -> bool {
    let path = local(path);
    let home = local(home);
    let lower = path.to_string_lossy().to_lowercase();
    Path::new(&lower).starts_with(home.to_string_lossy().to_lowercase())
        || !action.classify(&path).is_allowed()
}

pub(crate) fn literal(base: &Path, raw: &str) -> Result<PathBuf, HostError> {
    literal_in_roots(base, raw, &[])
}

/// Lexical + no-symlink check matching [`literal`], while additionally allowing
/// normalized `..` traversal and absolute paths that resolve inside one of the
/// host-verified `read_roots` (e.g. same-repo sibling worktrees or an
/// explicitly mounted same-Bot Matter managed worktree).
pub fn literal_in_roots(
    base: &Path,
    raw: &str,
    read_roots: &[PathBuf],
) -> Result<PathBuf, HostError> {
    literal_target(base, raw, read_roots, peer_policy::PathAction::Contents)
}

pub fn literal_target(
    base: &Path,
    raw: &str,
    read_roots: &[PathBuf],
    action: peer_policy::PathAction,
) -> Result<PathBuf, HostError> {
    let denied = HostError("protected_tool_target_denied");
    if raw.chars().any(char::is_control) || raw.starts_with("//") || raw.contains('\\') {
        return Err(denied);
    }
    let canon_base = std::fs::canonicalize(base).unwrap_or_else(|_| local(base));
    let canon_roots: Vec<PathBuf> = read_roots
        .iter()
        .filter(|r| peer_policy::current_read_root(r))
        .cloned()
        .collect();
    let path = if let Some(rest) = raw.strip_prefix("~/") {
        if rest.starts_with('/') {
            return Err(denied);
        }
        std::env::home_dir().ok_or(denied)?.join(rest)
    } else if Path::new(raw).is_absolute() {
        PathBuf::from(raw)
    } else {
        canon_base.join(raw)
    };
    let has_parent = path
        .components()
        .any(|c| c == std::path::Component::ParentDir);
    let mut normalized = PathBuf::new();
    for component in local(&path).components() {
        if component == std::path::Component::ParentDir {
            let allows_pop_beyond_base = !canon_roots.is_empty();
            if !allows_pop_beyond_base {
                if !normalized.starts_with(&canon_base)
                    || normalized == canon_base
                    || !normalized.is_dir()
                    || !std::fs::symlink_metadata(&normalized).is_ok_and(|m| !m.is_symlink())
                    || crate::harness::permissions::protected_runtime_path(&normalized)
                {
                    return Err(denied);
                }
            } else if !normalized.is_dir()
                || !std::fs::symlink_metadata(&normalized).is_ok_and(|m| !m.is_symlink())
            {
                return Err(denied);
            }
            if !normalized.pop() {
                return Err(denied);
            }
        } else {
            normalized.push(component);
        }
    }
    let path = normalized;
    if !path.is_absolute() {
        return Err(denied);
    }
    let matched_root = if path.starts_with(&canon_base) {
        Some(canon_base.as_path())
    } else {
        canon_roots
            .iter()
            .find(|root| path.starts_with(root.as_path()))
            .map(PathBuf::as_path)
    };
    if has_parent && matched_root.is_none() {
        return Err(denied);
    }
    if let Some(root) = matched_root {
        let rel = path.strip_prefix(root).unwrap_or(&path);
        if !rel.as_os_str().is_empty() && !action.classify(rel).is_allowed() {
            return Err(denied);
        }
        // Only walk ancestors INSIDE the matched root (never fail on OS
        // symlinks like macOS `/var` -> `/private/var` or `/tmp` -> `/private/tmp`).
        let mut cursor = path.as_path();
        loop {
            if let Ok(meta) = std::fs::symlink_metadata(cursor) {
                if meta.file_type().is_symlink() {
                    return Err(denied);
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    if !meta.is_dir() && (!meta.is_file() || meta.nlink() != 1) {
                        return Err(denied);
                    }
                }
            }
            if cursor == root {
                break;
            }
            let Some(parent) = cursor.parent() else {
                break;
            };
            cursor = parent;
        }
    } else {
        for p in path.ancestors() {
            if let Ok(meta) = std::fs::symlink_metadata(p) {
                if meta.file_type().is_symlink() {
                    return Err(denied);
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    if !meta.is_dir() && (!meta.is_file() || meta.nlink() != 1) {
                        return Err(denied);
                    }
                }
            }
        }
    }
    Ok(path)
}

#[test]
fn r41_ordinary_read_includes_git_query_and_image_read() {
    for cap in [
        "local.file.read",
        "local.file.list",
        "local.file.search",
        "local.search.aggregate",
        "local.git.query",
        "local.image.read",
    ] {
        assert!(ordinary_read(cap), "expected ordinary_read({cap})");
    }
    assert!(!ordinary_read("local.file.write"));
    assert!(!ordinary_read("local.shell.exec"));
}

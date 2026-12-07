//! Per-bot default start refs for ADR 144 managed worktrees.
//!
//! Desktop writes `projects/<workspaceId>/git-default-bases.json`. Dispatch reads it
//! only when the caller did not name a base: explicit ref, then this file, then the
//! checkout HEAD inference already inside worktree binding.

#[cfg(test)]
use crate::atomic_write;
use crate::is_valid_workspace_id;
#[cfg(test)]
use serde_json::json;
use serde_json::{Map, Value};
use std::{fs, path::Path};

const FILE: &str = "git-default-bases.json";
const MAX_BYTES: usize = 64 * 1024;
const MAX_BASES: usize = 32;

fn stored_base_ref(reference: &str) -> bool {
    crate::worktree::safe_base_ref(reference)
        && !reference.starts_with('/')
        && !reference.contains("..")
        && !reference.contains("@{")
        && !reference.contains(':')
}

fn bases_file(data_home: &Path, workspace_id: &str) -> Option<std::path::PathBuf> {
    is_valid_workspace_id(workspace_id)
        .then(|| data_home.join("projects").join(workspace_id).join(FILE))
}

fn read_bases(data_home: &Path, workspace_id: &str) -> Map<String, Value> {
    let Some(path) = bases_file(data_home, workspace_id) else {
        return Map::new();
    };
    let Ok(raw) = fs::read(&path) else {
        return Map::new();
    };
    if raw.len() > MAX_BYTES {
        return Map::new();
    }
    let Ok(value) = serde_json::from_slice::<Value>(&raw) else {
        return Map::new();
    };
    if value.get("schemaVersion").and_then(Value::as_u64) != Some(1) {
        return Map::new();
    }
    let Some(bases) = value.get("bases").and_then(Value::as_object) else {
        return Map::new();
    };
    bases
        .iter()
        .filter(|(key, reference)| {
            crate::worktree::baseline_repo_key(key)
                && reference.as_str().is_some_and(stored_base_ref)
        })
        .take(MAX_BASES)
        .map(|(key, reference)| (key.clone(), reference.clone()))
        .collect()
}

pub(crate) fn read_repo_default_base(
    data_home: &Path,
    workspace_id: &str,
    repo_key: &str,
) -> Option<String> {
    if !crate::worktree::baseline_repo_key(repo_key) {
        return None;
    }
    read_bases(data_home, workspace_id)
        .get(repo_key)
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// Explicit dispatch ref, otherwise the stored default for that repo key.
/// `None` leaves checkout HEAD inference to the worktree binder.
pub(crate) fn resolve_dispatch_base(
    data_home: &Path,
    workspace_id: &str,
    repo_key: Option<&str>,
    explicit: Option<&str>,
) -> Option<String> {
    let explicit = explicit.map(str::trim).filter(|value| !value.is_empty());
    if let Some(reference) = explicit {
        return Some(reference.to_owned());
    }
    read_repo_default_base(data_home, workspace_id, repo_key.unwrap_or("."))
}

#[cfg(test)]
pub(crate) fn write_repo_default_base(
    data_home: &Path,
    workspace_id: &str,
    repo_key: &str,
    base_ref: &str,
) -> Result<(), &'static str> {
    if !is_valid_workspace_id(workspace_id)
        || !crate::worktree::baseline_repo_key(repo_key)
        || !stored_base_ref(base_ref)
    {
        return Err("invalid_base_ref");
    }
    let path = bases_file(data_home, workspace_id).ok_or("invalid_workspace")?;
    let mut bases = read_bases(data_home, workspace_id);
    if bases.len() >= MAX_BASES && !bases.contains_key(repo_key) {
        return Err("git_discovery_limit");
    }
    bases.insert(repo_key.to_owned(), json!(base_ref));
    let body = serde_json::to_vec(&json!({ "schemaVersion": 1, "bases": bases }))
        .map_err(|_| "git_unavailable")?;
    atomic_write(&path, &body).map_err(|_| "git_unavailable")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_ref_beats_the_stored_repo_default_and_blank_means_unset() {
        let dir = tempfile::tempdir().unwrap();
        write_repo_default_base(dir.path(), "bot", ".", "baseline").unwrap();
        write_repo_default_base(dir.path(), "bot", "Peer-Agent", "origin/main").unwrap();
        assert_eq!(
            resolve_dispatch_base(dir.path(), "bot", None, Some("main")).as_deref(),
            Some("main")
        );
        assert_eq!(
            resolve_dispatch_base(dir.path(), "bot", None, Some("  ")).as_deref(),
            Some("baseline")
        );
        assert_eq!(
            resolve_dispatch_base(dir.path(), "bot", None, None).as_deref(),
            Some("baseline")
        );
        assert_eq!(
            resolve_dispatch_base(dir.path(), "bot", Some("Peer-Agent"), None).as_deref(),
            Some("origin/main")
        );
        assert_eq!(
            resolve_dispatch_base(dir.path(), "missing", None, None),
            None
        );
        assert!(write_repo_default_base(dir.path(), "bot", ".", "../escape").is_err());
        assert_eq!(
            read_repo_default_base(dir.path(), "bot", ".").as_deref(),
            Some("baseline")
        );
    }
}

//! Host-level cross-Matter canonical path RW lease manager (ADR 164 §3.1).
//!
//! Enforces multi-reader, single-writer exclusion on canonical paths for
//! `WorkspaceBinding::InPlace` runs so two concurrent in-place tasks cannot
//! corrupt overlapping directories (same path, ancestor, or descendant).
//! `WorkspaceBinding::GitWorktree` runs bind isolated managed worktree paths
//! under `goal-plans/worktrees/<id>` and naturally do not overlap.

use crate::ProjectError;
use serde_json::json;
use std::{
    collections::HashMap,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, Weak},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PathLeaseMode {
    ReadOnly,
    Write,
}

impl PathLeaseMode {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::Write => "write",
        }
    }
}

#[derive(Debug, Clone)]
struct PathLeaseEntry {
    run_id: String,
    matter_id: Option<String>,
    mode: PathLeaseMode,
    canonical_path: PathBuf,
}

#[derive(Default)]
pub(crate) struct PathLeaseManager {
    active: Mutex<HashMap<String, PathLeaseEntry>>,
}

static REGISTRY: OnceLock<Mutex<HashMap<PathBuf, Weak<PathLeaseManager>>>> = OnceLock::new();

pub(crate) fn paths_overlap(a: &Path, b: &Path) -> bool {
    a == b || a.starts_with(b) || b.starts_with(a)
}

fn sanitized_scope_hint(path: &Path) -> String {
    let parts: Vec<String> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    let tail = if parts.len() > 2 {
        format!(".../{}/{}", parts[parts.len() - 2], parts[parts.len() - 1])
    } else if !parts.is_empty() {
        parts.join("/")
    } else {
        "workspace".to_owned()
    };
    let redacted = crate::redact_shell_output(&tail);
    redacted.chars().take(120).collect()
}

fn lock_error(holder: &PathLeaseEntry) -> ProjectError {
    ProjectError::new(
        "WORKSPACE_WRITE_LOCKED",
        json!({
            "message": "Another active in-place run holds a conflicting path lease on this directory.",
            "reasonCode": "workspace_write_locked",
            "holderMatterId": holder.matter_id,
            "holderRunId": holder.run_id,
            "holderMode": holder.mode.as_str(),
            "scopeHint": sanitized_scope_hint(&holder.canonical_path),
        })
        .to_string(),
    )
}

fn canonicalize_checked(
    target: &Path,
    authorized_root: Option<&Path>,
) -> Result<PathBuf, ProjectError> {
    let canonical_target = target
        .canonicalize()
        .map_err(|_| ProjectError::code("workspace_unavailable"))?;
    if !canonical_target.is_dir() {
        return Err(ProjectError::code("workspace_unavailable"));
    }
    if let Some(root) = authorized_root {
        let canonical_root = root
            .canonicalize()
            .map_err(|_| ProjectError::code("target_not_authorized"))?;
        if !canonical_target.starts_with(&canonical_root) {
            return Err(ProjectError::code("target_not_authorized"));
        }
    }
    Ok(canonical_target)
}

impl PathLeaseManager {
    pub(crate) fn for_home(data_home: &Path) -> Arc<Self> {
        let key = data_home
            .canonicalize()
            .unwrap_or_else(|_| data_home.to_path_buf());
        let registry = REGISTRY.get_or_init(|| Mutex::new(HashMap::new()));
        let mut guard = registry.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, weak| weak.strong_count() > 0);
        if let Some(existing) = guard.get(&key).and_then(Weak::upgrade) {
            return existing;
        }
        let created = Arc::new(Self::default());
        guard.insert(key, Arc::downgrade(&created));
        created
    }

    fn find_conflict<'a>(
        active: &'a HashMap<String, PathLeaseEntry>,
        canonical_target: &Path,
        mode: PathLeaseMode,
        ignore_run_id: Option<&str>,
    ) -> Option<&'a PathLeaseEntry> {
        active.values().find(|entry| {
            if ignore_run_id.is_some_and(|id| id == entry.run_id) {
                return false;
            }
            let mode_conflicts = match (mode, entry.mode) {
                (PathLeaseMode::ReadOnly, PathLeaseMode::ReadOnly) => false,
                (PathLeaseMode::ReadOnly, PathLeaseMode::Write)
                | (PathLeaseMode::Write, PathLeaseMode::ReadOnly)
                | (PathLeaseMode::Write, PathLeaseMode::Write) => true,
            };
            mode_conflicts && paths_overlap(canonical_target, &entry.canonical_path)
        })
    }

    pub(crate) fn check_conflict(
        &self,
        target: &Path,
        authorized_root: Option<&Path>,
        mode: PathLeaseMode,
        ignore_run_id: Option<&str>,
    ) -> Result<PathBuf, ProjectError> {
        let canonical = canonicalize_checked(target, authorized_root)?;
        let active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(holder) = Self::find_conflict(&active, &canonical, mode, ignore_run_id) {
            return Err(lock_error(holder));
        }
        Ok(canonical)
    }

    pub(crate) fn acquire_provisional(
        self: &Arc<Self>,
        target: &Path,
        authorized_root: Option<&Path>,
        mode: PathLeaseMode,
        matter_id: Option<&str>,
        run_id: &str,
        ignore_run_id: Option<&str>,
    ) -> Result<ProvisionalPathLease, ProjectError> {
        let canonical = canonicalize_checked(target, authorized_root)?;
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(holder) = Self::find_conflict(&active, &canonical, mode, ignore_run_id)
            && holder.run_id != run_id
        {
            return Err(lock_error(holder));
        }
        active.insert(
            run_id.to_owned(),
            PathLeaseEntry {
                run_id: run_id.to_owned(),
                matter_id: matter_id.map(str::to_owned),
                mode,
                canonical_path: canonical,
            },
        );
        Ok(ProvisionalPathLease {
            manager: Arc::clone(self),
            key: Some(run_id.to_owned()),
        })
    }

    pub(crate) fn attach_execution_guard(
        self: &Arc<Self>,
        run_id: &str,
    ) -> ExecutionPathLeaseGuard {
        ExecutionPathLeaseGuard {
            manager: Arc::clone(self),
            run_id: Some(run_id.to_owned()),
        }
    }

    pub(crate) fn release_run(&self, run_id: &str) {
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        active.remove(run_id);
    }

    #[cfg(test)]
    pub(crate) fn active_count(&self) -> usize {
        self.active.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

/// RAII rollback guard for L1 admission. Automatically releases the lease if
/// admission fails or panics before `.commit()`.
pub(crate) struct ProvisionalPathLease {
    manager: Arc<PathLeaseManager>,
    key: Option<String>,
}

impl ProvisionalPathLease {
    pub(crate) fn commit(mut self) {
        self.key = None;
    }
}

impl Drop for ProvisionalPathLease {
    fn drop(&mut self) {
        if let Some(key) = self.key.take() {
            self.manager.release_run(&key);
        }
    }
}

/// RAII release guard bound to worker execution lifecycle so completion,
/// failure, cancellation, `effect_unknown`, or panic never leaks a lease.
pub(crate) struct ExecutionPathLeaseGuard {
    manager: Arc<PathLeaseManager>,
    run_id: Option<String>,
}

impl ExecutionPathLeaseGuard {
    pub(crate) fn keep_alive(&mut self) {
        self.run_id = None;
    }
}

impl Drop for ExecutionPathLeaseGuard {
    fn drop(&mut self) {
        if let Some(run_id) = self.run_id.take() {
            self.manager.release_run(&run_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn canonical_path_rw_lease_enforces_overlap_and_releases_on_drop() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let child = workspace.path().join("subdir");
        let sibling = workspace.path().join("subdir-other");
        fs::create_dir_all(&child).unwrap();
        fs::create_dir_all(&sibling).unwrap();

        let mgr = PathLeaseManager::for_home(home.path());

        // Multi-read concurrent on same and nested directories is allowed.
        let r1 = mgr
            .acquire_provisional(
                workspace.path(),
                Some(workspace.path()),
                PathLeaseMode::ReadOnly,
                Some("m-r1"),
                "run-r1",
                None,
            )
            .unwrap();
        let r2 = mgr
            .acquire_provisional(
                &child,
                Some(workspace.path()),
                PathLeaseMode::ReadOnly,
                Some("m-r2"),
                "run-r2",
                None,
            )
            .unwrap();
        // Write while read is active conflicts with WORKSPACE_WRITE_LOCKED.
        let err = mgr
            .acquire_provisional(
                workspace.path(),
                Some(workspace.path()),
                PathLeaseMode::Write,
                Some("m-w1"),
                "run-w1",
                None,
            )
            .err()
            .expect("write should conflict with active read");
        assert_eq!(err.code, "WORKSPACE_WRITE_LOCKED");
        drop(r1);
        drop(r2);
        assert_eq!(mgr.active_count(), 0);

        // Write on ancestor blocks write on same dir and descendant, but allows non-overlapping sibling.
        let w_child = mgr
            .acquire_provisional(
                &child,
                Some(workspace.path()),
                PathLeaseMode::Write,
                Some("m-w-child"),
                "run-w-child",
                None,
            )
            .unwrap();
        let err_ancestor = mgr
            .acquire_provisional(
                workspace.path(),
                Some(workspace.path()),
                PathLeaseMode::Write,
                Some("m-w-root"),
                "run-w-root",
                None,
            )
            .err()
            .expect("ancestor write must conflict");
        assert_eq!(err_ancestor.code, "WORKSPACE_WRITE_LOCKED");
        let detail: serde_json::Value = serde_json::from_str(&err_ancestor.detail).unwrap();
        assert_eq!(detail["holderMatterId"], "m-w-child");
        assert_eq!(detail["holderRunId"], "run-w-child");

        let w_sibling = mgr
            .acquire_provisional(
                &sibling,
                Some(workspace.path()),
                PathLeaseMode::Write,
                Some("m-w-sib"),
                "run-w-sib",
                None,
            )
            .unwrap();
        assert_eq!(mgr.active_count(), 2);

        w_child.commit();
        drop(w_sibling);
        assert_eq!(mgr.active_count(), 1);
        mgr.release_run("run-w-child");
        assert_eq!(mgr.active_count(), 0);
    }
}

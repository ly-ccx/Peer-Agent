//! Scope supplied by the delegated host after it has verified its delivery binding.
use super::*;
use crate::input_diagnostic::InputDiagnostic;
use sha2::{Digest, Sha256};
use std::{fs, io, path::Component};

pub(super) const PATH_DENIED: InputDiagnostic = InputDiagnostic::new(
    "write_scope_denied",
    "path_outside_execution_scope",
    "path",
    "Use a path inside this task's execution root or its task temporary directory.",
);
pub(super) const CWD_DENIED: InputDiagnostic = InputDiagnostic::new(
    "write_scope_denied",
    "cwd_outside_execution_scope",
    "cwd",
    "Use a directory inside this task's execution root.",
);
pub(super) const COMMAND_DENIED: InputDiagnostic = InputDiagnostic::new(
    "write_scope_denied",
    "command_outside_execution_scope",
    "command",
    "Use a single command with task-local paths. Shell expressions, directory changes and Git metadata writes require a governed capability.",
);
pub(super) const BUILD_CONFLICT: InputDiagnostic = InputDiagnostic::new(
    "execution_resource_conflict",
    "unallocated_build_or_dev_resource",
    "command",
    "Shared build directory overrides and dev server ports require an allocated task resource.",
);

pub(crate) fn recorded(error: &Value) -> Option<InputDiagnostic> {
    [
        PATH_DENIED,
        CWD_DENIED,
        COMMAND_DENIED,
        BUILD_CONFLICT,
        crate::sandbox_runtime::SHELL_UNAVAILABLE,
    ]
    .into_iter()
    .find(|diagnostic| diagnostic.matches_record(error))
}

#[derive(Clone)]
pub struct WriteScope {
    root: PathBuf,
    temporary: PathBuf,
    root_identity: String,
    temporary_identity: String,
}

fn identity(path: &Path) -> Result<String, HostError> {
    if fs::canonicalize(path).as_deref().ok() != Some(path) {
        return Err(HostError("write_scope_changed"));
    }
    Ok(peer_store::directory_resource(path, false)?.identity)
}

fn create_child(parent: &Path, name: &str) -> Result<PathBuf, HostError> {
    let path = parent.join(name);
    match fs::create_dir(&path) {
        Ok(()) => (),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
        Err(_) => return Err(HostError("task_temp_unavailable")),
    }
    if fs::canonicalize(&path).as_deref().ok() != Some(path.as_path()) || !path.is_dir() {
        return Err(HostError("task_temp_unavailable"));
    }
    Ok(path)
}

impl WriteScope {
    pub(crate) fn open(home: &Path, root: &Path, task: &str) -> Result<Self, HostError> {
        let root_identity = identity(root)?;
        let home = fs::canonicalize(home).map_err(|_| HostError("task_temp_unavailable"))?;
        let goal_plans = create_child(&home, "goal-plans")?;
        let task_dirs = create_child(&goal_plans, "worktree-tmp")?;
        let temporary = create_child(&task_dirs, &format!("{:x}", Sha256::digest(task)))?;
        if temporary.starts_with(root) || root.starts_with(&temporary) {
            return Err(HostError("task_temp_unavailable"));
        }
        let temporary_identity = identity(&temporary)?;
        Ok(Self {
            root: root.to_owned(),
            temporary,
            root_identity,
            temporary_identity,
        })
    }

    pub(crate) fn check_current(&self) -> Result<(), HostError> {
        if identity(&self.root)? != self.root_identity
            || identity(&self.temporary)? != self.temporary_identity
        {
            return Err(HostError("write_scope_changed"));
        }
        Ok(())
    }

    pub(crate) fn check_workspace(&self, workspace: &Path) -> Result<(), HostError> {
        if workspace != self.root {
            return Err(HostError("write_scope_changed"));
        }
        self.check_current()
    }

    pub(super) fn facts(&self, enforcement: &str) -> Value {
        json!({
            "kind": "local_write",
            "executionRoot": self.root,
            "temporaryRoot": self.temporary,
            "enforcement": enforcement,
        })
    }

    pub(crate) fn file(&self, base: &Path, input: &str) -> Result<PathBuf, InputDiagnostic> {
        self.resolve(base, input, true).ok_or(PATH_DENIED)
    }

    pub(super) fn cwd(&self, input: Option<&str>) -> Result<PathBuf, InputDiagnostic> {
        let path = self.resolve(&self.root, input.unwrap_or("."), false);
        path.filter(|path| path.starts_with(&self.root) && path.is_dir())
            .ok_or(CWD_DENIED)
    }

    fn resolve(&self, base: &Path, input: &str, allow_missing: bool) -> Option<PathBuf> {
        self.check_current().ok()?;
        let input = input.trim();
        if input.is_empty() || input.len() > 8192 || input.contains('\0') {
            return None;
        }
        let input = Path::new(input);
        // Join rejects drive-relative and root-relative Windows paths through the
        // is_absolute check below instead of silently adopting the active drive.
        if cfg!(windows) && input.components().any(|c| c == Component::ParentDir) {
            return None;
        }
        if !input.is_absolute()
            && input
                .components()
                .any(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
        {
            return None;
        }
        let absolute = base.join(input);
        if has_git_component(&absolute) {
            return None;
        }
        let resolved = resolve_prefix(&absolute, allow_missing)?;
        self.contains(&resolved).then_some(resolved)
    }

    pub(crate) fn contains(&self, path: &Path) -> bool {
        !has_git_component(path)
            && (path.starts_with(&self.root) || path.starts_with(&self.temporary))
    }
}

fn has_git_component(path: &Path) -> bool {
    path.components().any(|c| {
        let Component::Normal(name) = c else {
            return false;
        };
        let name = name.to_string_lossy();
        // Windows aliases, alternate streams and device paths are not regular
        // task files. Reject those names before appending any missing suffix.
        name.trim_end_matches(['.', ' '])
            .eq_ignore_ascii_case(".git")
            || (cfg!(windows)
                && (name.contains(':')
                    || name.ends_with(['.', ' '])
                    || matches!(
                        name.split('.')
                            .next()
                            .unwrap_or("")
                            .to_ascii_uppercase()
                            .as_str(),
                        "CON"
                            | "PRN"
                            | "AUX"
                            | "NUL"
                            | "COM1"
                            | "COM2"
                            | "COM3"
                            | "COM4"
                            | "COM5"
                            | "COM6"
                            | "COM7"
                            | "COM8"
                            | "COM9"
                            | "LPT1"
                            | "LPT2"
                            | "LPT3"
                            | "LPT4"
                            | "LPT5"
                            | "LPT6"
                            | "LPT7"
                            | "LPT8"
                            | "LPT9"
                    )))
    })
}

fn resolve_prefix(path: &Path, allow_missing: bool) -> Option<PathBuf> {
    let mut prefix = path;
    let mut suffix = Vec::new();
    let mut canonical = loop {
        match fs::canonicalize(prefix) {
            Ok(path) => break path,
            Err(error) if allow_missing && error.kind() == io::ErrorKind::NotFound => {
                // A dangling link or a missing directory followed by ".."
                // cannot become an inferred in-scope destination.
                if fs::symlink_metadata(prefix).is_ok() {
                    return None;
                }
                suffix.push(prefix.file_name()?);
                prefix = prefix.parent()?;
            }
            Err(_) => return None,
        }
    };
    canonical.extend(suffix.into_iter().rev());
    Some(canonical)
}

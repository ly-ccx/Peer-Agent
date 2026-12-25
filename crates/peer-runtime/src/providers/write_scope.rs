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
    "That command leaves this task's execution root, changes Git metadata, reads credentials, or uses an unsupported shell expression.",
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
    home: PathBuf,
    /// Source checkout identity for Vault only. Never expands readable or writable paths.
    pub(crate) task_repository: Option<PathBuf>,
    temporary: PathBuf,
    root_identity: String,
    temporary_identity: String,
    read_roots: Vec<PathBuf>,
    allow_external_non_protected_reads: bool,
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
    pub fn open_for_read_roots(
        home: &Path,
        root: &Path,
        task: &str,
        read_roots: &[PathBuf],
    ) -> Result<Self, HostError> {
        let mut scope = Self::open(home, root, task)?;
        for read_root in read_roots {
            let _ = scope.allow_read_root(read_root);
        }
        Ok(scope)
    }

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
            home,
            task_repository: None,
            temporary,
            root_identity,
            temporary_identity,
            read_roots: Vec::new(),
            allow_external_non_protected_reads: false,
        })
    }

    /// Under `FullLocal` on non-managed Bots, allow read-only commands to inspect
    /// non-protected external directories (such as companion reference repos).
    /// Writes remain strictly locked to `self.root` and `self.temporary`.
    pub(crate) fn set_external_non_protected_reads(&mut self, allow: bool) {
        self.allow_external_non_protected_reads = allow;
    }

    /// Host-verified read-only roots (origin workspace, same-repo sibling
    /// worktrees, and explicitly referenced same-Bot Matter managed worktrees).
    pub fn read_roots(&self) -> &[PathBuf] {
        &self.read_roots
    }

    pub fn contains_verified_read_root(&self, path: &Path) -> bool {
        let canon = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        self.read_roots.iter().any(|root| {
            let Ok(rel) = canon.strip_prefix(root) else {
                return false;
            };
            rel.as_os_str().is_empty() || peer_policy::classify_path(rel).is_allowed()
        })
    }

    /// A verified origin workspace or sibling worktree may be read. Writes stay on the execution root.
    pub(crate) fn allow_read_root(&mut self, path: &Path) -> Result<(), HostError> {
        let path = fs::canonicalize(path).map_err(|_| HostError("write_scope_changed"))?;
        let managed_wt = path.starts_with(self.home.join("goal-plans/worktrees"));
        let denied = if managed_wt {
            let rel = path
                .strip_prefix(self.home.join("goal-plans/worktrees"))
                .unwrap_or(&path);
            has_git_component(&path) || !peer_policy::classify_path(rel).is_allowed()
        } else {
            has_git_component(&path) || sensitive_path(&path)
        };
        if !path.is_dir() || denied {
            return Err(HostError("write_scope_changed"));
        }
        if !self.read_roots.iter().any(|root| root == &path) {
            self.read_roots.push(path);
        }
        Ok(())
    }

    pub fn check_current(&self) -> Result<(), HostError> {
        if identity(&self.root)? != self.root_identity
            || identity(&self.temporary)? != self.temporary_identity
            || self.read_roots.iter().any(|root| {
                // An unrelated read-only sibling worktree cleaned up by background GC
                // (`NotFound`) cannot be traversed/written and must not invalidate the
                // worker's own intact `root` / `temporary` write scope (r45f #89 root cause).
                // If the path still exists, strictly verify no symlink/canonical drift occurred.
                match fs::symlink_metadata(root) {
                    Err(err) if err.kind() == io::ErrorKind::NotFound => false,
                    Err(_) => true,
                    Ok(meta) => {
                        meta.file_type().is_symlink()
                            || fs::canonicalize(root).as_deref().ok() != Some(root.as_path())
                    }
                }
            })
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
        self.resolve(base, input, true, false).ok_or(PATH_DENIED)
    }

    pub(crate) fn file_read(&self, base: &Path, input: &str) -> Result<PathBuf, InputDiagnostic> {
        self.resolve(base, input, true, true).ok_or(PATH_DENIED)
    }

    pub(super) fn cwd(&self, input: Option<&str>) -> Result<PathBuf, InputDiagnostic> {
        let path = self.resolve(&self.root, input.unwrap_or("."), false, false);
        path.filter(|path| path.starts_with(&self.root) && path.is_dir())
            .ok_or(CWD_DENIED)
    }

    fn resolve(
        &self,
        base: &Path,
        input: &str,
        allow_missing: bool,
        read: bool,
    ) -> Option<PathBuf> {
        self.check_current().ok()?;
        let input = input.trim();
        if input.is_empty() || input.len() > 8192 || input.contains('\0') {
            return None;
        }
        let expanded = expand_user(input);
        let input = Path::new(&expanded);
        // Reject drive-relative and root-relative Windows paths instead of
        // silently adopting the active drive.
        if !input.is_absolute()
            && input
                .components()
                .any(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
        {
            return None;
        }
        let absolute = join_resolving_parent_dirs(base, input)?;
        if has_git_component(&absolute) {
            return None;
        }
        let resolved = resolve_prefix(&absolute, allow_missing)?;
        if has_git_component(&resolved) {
            return None;
        }
        if read {
            if let Some(root) = self
                .read_roots
                .iter()
                .find(|root| resolved.starts_with(root.as_path()))
            {
                let rel = resolved.strip_prefix(root).unwrap_or(&resolved);
                if rel.as_os_str().is_empty() || peer_policy::classify_path(rel).is_allowed() {
                    return Some(resolved);
                }
                return None;
            }
            if sensitive_path(&resolved) {
                return None;
            }
            return self.contains_read(&resolved).then_some(resolved);
        }
        if sensitive_path(&resolved) {
            return None;
        }
        self.contains(&resolved).then_some(resolved)
    }

    pub(crate) fn contains(&self, path: &Path) -> bool {
        !has_git_component(path)
            && (path.starts_with(&self.root) || path.starts_with(&self.temporary))
    }

    fn contains_read(&self, path: &Path) -> bool {
        if has_git_component(path) || sensitive_path(path) {
            return false;
        }
        if self.contains(path) || self.read_roots.iter().any(|root| path.starts_with(root)) {
            return true;
        }
        self.allow_external_non_protected_reads && !self.protected_external_read(path)
    }

    fn protected_external_read(&self, path: &Path) -> bool {
        has_git_component(path)
            || sensitive_path(path)
            || crate::harness::permissions::protected_runtime_path(path)
            || crate::manifest::contains_high_confidence_secret(&path.to_string_lossy())
            || path.starts_with(&self.home)
    }
}

fn expand_user(input: &str) -> String {
    if input != "~" && !input.starts_with("~/") {
        return input.to_owned();
    }
    let Some(home) = std::env::var_os("HOME").filter(|home| !home.is_empty()) else {
        return input.to_owned();
    };
    let mut path = PathBuf::from(home);
    if let Some(rest) = input.strip_prefix("~/") {
        path.push(rest);
    }
    path.to_string_lossy().into_owned()
}

pub(super) fn sensitive_path(path: &Path) -> bool {
    let text = path
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    if text.contains(".peer-agent/credential") {
        return true;
    }
    !peer_policy::classify_path(path).is_allowed()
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

pub(crate) fn resolve_prefix(path: &Path, allow_missing: bool) -> Option<PathBuf> {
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

fn has_verbatim_parent_or_slash(path: &Path) -> bool {
    let is_verbatim = matches!(
        path.components().next(),
        Some(Component::Prefix(prefix)) if prefix.kind().is_verbatim()
    ) || path.to_string_lossy().starts_with(r"\\?\");
    if !is_verbatim {
        return false;
    }
    path.components().any(|component| match component {
        Component::ParentDir => true,
        Component::Normal(part) => {
            let text = part.to_string_lossy();
            text.contains('/') || text.split(['/', '\\']).any(|segment| segment == "..")
        }
        _ => false,
    })
}

/// Join `input` onto canonical `base`, stepping through `..` against real
/// canonicalized directories instead of appending raw `..` or `/` onto a
/// Windows verbatim (`\\?\`) prefix. Missing directories or symlinks before
/// `..` are never flattened lexically.
fn join_resolving_parent_dirs(base: &Path, input: &Path) -> Option<PathBuf> {
    if has_verbatim_parent_or_slash(input) {
        return None;
    }
    if matches!(
        input.components().next(),
        Some(Component::Prefix(prefix)) if prefix.kind().is_verbatim()
    ) {
        return Some(input.to_path_buf());
    }
    let has_parent = input.components().any(|c| c == Component::ParentDir);
    if input.is_absolute() && !has_parent {
        return Some(input.to_path_buf());
    }
    let mut current = if input.is_absolute() {
        input
            .components()
            .take_while(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
            .collect::<PathBuf>()
    } else {
        base.to_path_buf()
    };
    for component in input.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => {
                if !input.is_absolute() {
                    return None;
                }
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if has_git_component(&current) {
                    return None;
                }
                current = fs::canonicalize(&current).ok()?;
                if has_git_component(&current) {
                    return None;
                }
                if !current.pop() {
                    return None;
                }
            }
            Component::Normal(part) => {
                if part == ".."
                    || part
                        .to_string_lossy()
                        .split(['/', '\\'])
                        .any(|segment| segment == "..")
                {
                    return None;
                }
                current.push(part);
            }
        }
    }
    Some(current)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_resolving_parent_dirs_blocks_missing_git_sensitive_and_verbatim_traversal() {
        assert!(has_verbatim_parent_or_slash(Path::new(
            r"\\?\C:\Users\runner\Peer-Agent\..\Peer-Knowledge\file.md"
        )));
        assert!(has_verbatim_parent_or_slash(Path::new(
            r"\\?\C:\Users\runner\Peer-Agent\../Peer-Knowledge/file.md"
        )));
        assert!(!has_verbatim_parent_or_slash(Path::new(
            r"\\?\C:\Users\runner\Peer-Knowledge\file.md"
        )));
        assert!(sensitive_path(Path::new(
            r"C:\Users\alice\.peer-agent\credential-cache"
        )));

        let base = tempfile::tempdir().unwrap();
        let base_canon = fs::canonicalize(base.path()).unwrap();
        let home = base_canon.join("peer-home");
        let work = base_canon.join("Peer-Agent");
        let sibling = base_canon.join("Peer-Knowledge");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(work.join("sub")).unwrap();
        fs::create_dir_all(work.join(".git")).unwrap();
        fs::create_dir_all(&sibling).unwrap();
        fs::write(work.join("inside.txt"), "ok").unwrap();
        fs::write(sibling.join("ref.md"), "ref").unwrap();

        let mut scope = WriteScope::open(&home, &work, "ws-parent-dir-test").unwrap();
        // Default: sibling read is denied.
        assert!(scope.file_read(&work, "../Peer-Knowledge/ref.md").is_err());

        // FullLocal external read: sibling read resolves cleanly, writes stay blocked.
        scope.set_external_non_protected_reads(true);
        assert_eq!(
            scope.file_read(&work, "../Peer-Knowledge/ref.md").unwrap(),
            sibling.join("ref.md")
        );
        assert!(scope.file(&work, "../Peer-Knowledge/ref.md").is_err());

        // Missing dir before `..` and `.git/..` are always rejected.
        assert!(scope.file_read(&work, "missing/../inside.txt").is_err());
        assert!(scope.file_read(&work, ".git/../inside.txt").is_err());

        // Existing subdirectory followed by `..` staying inside execution root resolves cleanly.
        assert_eq!(
            scope.file_read(&work, "sub/../inside.txt").unwrap(),
            work.join("inside.txt")
        );
    }
}

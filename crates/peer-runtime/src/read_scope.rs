//! Concrete local read scopes, shared by actual native Hosts.
use crate::capability::CapabilityError as HostError;
use peer_protocol::{LocalReadPermissionScope, LocalReadScopeKind};
use serde_json::{Value, json};
use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
};

pub(crate) enum ReadScopeObservation {
    Resolved {
        scope: ResolvedReadScope,
        inside: bool,
    },
    InvalidTarget(HostError),
}

struct ObservedPath {
    path: String,
    directory: bool,
}

enum PathError {
    Invalid,
    Io(ErrorKind),
}

impl ObservedPath {
    fn inspect(path: &Path) -> Result<Self, PathError> {
        if !path.is_absolute() || path.as_os_str().len() > 8192 {
            return Err(PathError::Invalid);
        }
        let io_error = |error: std::io::Error| PathError::Io(error.kind());
        let path = std::fs::canonicalize(path).map_err(io_error)?;
        let meta = std::fs::metadata(&path).map_err(io_error)?;
        if !meta.is_dir() && !meta.is_file() {
            return Err(PathError::Invalid);
        }
        let path = path
            .to_str()
            .filter(|s| s.len() <= 8192)
            .ok_or(PathError::Invalid)?
            .to_owned();
        Ok(Self {
            path,
            directory: meta.is_dir(),
        })
    }

    fn workspace(path: &Path) -> Result<Self, HostError> {
        match Self::inspect(path) {
            Ok(root) if root.directory => Ok(root),
            _ => Err(HostError("read_scope_invalid")),
        }
    }
}

#[derive(Clone)]
pub(crate) struct ResolvedReadScope {
    pub(crate) facts: LocalReadPermissionScope,
    directory: bool,
}
impl ResolvedReadScope {
    pub(crate) async fn observe(
        path: PathBuf,
        capability: String,
        workspace: PathBuf,
    ) -> Result<Self, HostError> {
        tokio::task::spawn_blocking(move || Self::observe_sync(path, capability, workspace))
            .await
            .map_err(|_| HostError("read_scope_unavailable"))?
    }

    pub(crate) fn observe_sync(
        path: PathBuf,
        capability: String,
        workspace: PathBuf,
    ) -> Result<Self, HostError> {
        let target = ObservedPath::inspect(&path).map_err(|error| match error {
            PathError::Invalid => HostError("read_scope_invalid"),
            PathError::Io(_) => HostError("git_path_not_found"),
        })?;
        let workspace = ObservedPath::workspace(&workspace)?;
        Ok(Self::from_observation(target, capability, workspace.path))
    }

    /// Only a failure to resolve the tool's own target can be settled as a
    /// request failure. Workspace and unexpected observation errors stay fatal.
    pub(crate) async fn observe_request(
        path: PathBuf,
        capability: String,
        workspace: PathBuf,
        path_unavailable: &'static str,
    ) -> Result<ReadScopeObservation, HostError> {
        tokio::task::spawn_blocking(move || {
            let workspace_root = || {
                let root = ObservedPath::workspace(&workspace)
                    .map_err(|_| HostError("invalid_workspace"))?;
                if Path::new(&root.path) != workspace {
                    return Err(HostError("read_scope_changed"));
                }
                Ok(root)
            };
            let root = workspace_root()?;
            let error = match ObservedPath::inspect(&path) {
                Ok(target) => {
                    let inside = Path::new(&target.path).starts_with(&root.path);
                    let workspace = root.path.clone();
                    let scope = Self::from_observation(
                        if inside { root } else { target },
                        capability,
                        workspace,
                    );
                    return Ok(ReadScopeObservation::Resolved { scope, inside });
                }
                Err(PathError::Invalid) => HostError("read_scope_invalid"),
                Err(PathError::Io(
                    ErrorKind::NotFound
                    | ErrorKind::NotADirectory
                    | ErrorKind::PermissionDenied
                    | ErrorKind::InvalidInput
                    | ErrorKind::InvalidFilename,
                )) => HostError(path_unavailable),
                Err(PathError::Io(_)) => return Err(HostError("read_scope_unavailable")),
            };
            // A root removed or redirected during observation is a host fault.
            workspace_root()?;
            Ok(ReadScopeObservation::InvalidTarget(error))
        })
        .await
        .map_err(|_| HostError("read_scope_unavailable"))?
    }

    fn from_observation(target: ObservedPath, capability: String, workspace: String) -> Self {
        Self {
            facts: LocalReadPermissionScope {
                kind: LocalReadScopeKind::FileRead,
                capability_id: capability,
                path: target.path,
                workspace_path: Some(workspace),
            },
            directory: target.directory,
        }
    }
    pub(crate) fn validate(&self) -> Result<(), HostError> {
        let path = Path::new(&self.facts.path);
        let current = std::fs::canonicalize(path).map_err(|_| HostError("read_scope_changed"))?;
        let meta = std::fs::metadata(&current).map_err(|_| HostError("read_scope_changed"))?;
        if current != path
            || meta.is_dir() != self.directory
            || (!self.directory && !meta.is_file())
        {
            return Err(HostError("read_scope_changed"));
        }
        Ok(())
    }
    pub(crate) fn covers(&self, path: &Path) -> bool {
        let root = Path::new(&self.facts.path);
        path == root || self.directory && path.starts_with(root)
    }
    pub(crate) fn value(&self) -> Value {
        serde_json::to_value(&self.facts).expect("read scope facts")
    }
    pub(crate) fn approval_digest(&self, original: &str) -> Result<String, HostError> {
        peer_protocol::approval_args_digest(
            &json!({"originalArgsDigest":original,"readScope":self.facts}),
        )
        .map_err(|_| HostError("permission_arguments_invalid"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn scoped_file_read_reports_unresolvable_targets_with_the_file_error() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().canonicalize().unwrap();
        let file = workspace.join("file");
        std::fs::write(&file, "source").unwrap();
        for path in [workspace.join("missing"), file.join("child")] {
            let result = ResolvedReadScope::observe_request(
                path,
                "local.file.read".into(),
                workspace.clone(),
                "file_unavailable",
            )
            .await
            .unwrap();
            assert!(matches!(
                result,
                ReadScopeObservation::InvalidTarget(HostError("file_unavailable"))
            ));
        }
    }
}

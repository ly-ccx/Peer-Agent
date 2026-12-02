//! Native Host resource derivation; declaring a scope never grants filesystem
//! access. Mirrors execution-scopes.mjs, including Git's shared common directory.
use super::ResourceError;
use peer_protocol::{ExecutionResourceScope, normalize_execution_resource_scope};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Component, Path, PathBuf},
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceIdentity {
    pub resource_ref: String,
    pub identity: String,
}

fn resolved(
    path: &Path,
    allow_missing: bool,
) -> Result<(PathBuf, fs::Metadata, bool), ResourceError> {
    if !path.is_absolute() || path.as_os_str().len() > 8192 {
        return Err(ResourceError::Scope);
    }
    let mut existing = path;
    let mut suffix = Vec::new();
    let mut canonical = loop {
        match fs::canonicalize(existing) {
            Ok(path) => break path,
            Err(error) if allow_missing && error.kind() == std::io::ErrorKind::NotFound => {
                // A dangling symlink is an identity change, not a missing path.
                match fs::symlink_metadata(existing) {
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
                    _ => return Err(ResourceError::Scope),
                }
                suffix.push(existing.file_name().ok_or(ResourceError::Scope)?);
                existing = existing.parent().ok_or(ResourceError::Scope)?;
            }
            Err(_) => return Err(ResourceError::Scope),
        }
    };
    let meta = fs::metadata(&canonical).map_err(|_| ResourceError::Scope)?;
    let missing = !suffix.is_empty();
    for item in suffix.into_iter().rev() {
        canonical.push(item);
    }
    Ok((canonical, meta, missing))
}
pub fn file_metadata_identity(meta: &fs::Metadata) -> Result<String, ResourceError> {
    let (dev, ino) = crate::platform::metadata_dev_ino(meta);
    if dev > 9_007_199_254_740_991 || ino > 9_007_199_254_740_991 {
        return Err(ResourceError::Scope);
    }
    Ok(format!("{dev}:{ino}"))
}
pub fn directory_resource(
    path: impl AsRef<Path>,
    allow_missing: bool,
) -> Result<ResourceIdentity, ResourceError> {
    let (path, meta, missing) = resolved(path.as_ref(), allow_missing)?;
    if !meta.is_dir() {
        return Err(ResourceError::Scope);
    }
    Ok(ResourceIdentity {
        resource_ref: format!("directory:{}", path.to_str().ok_or(ResourceError::Scope)?),
        identity: if missing {
            "missing".into()
        } else {
            file_metadata_identity(&meta)?
        },
    })
}
pub fn file_resource(
    path: impl AsRef<Path>,
    allow_missing: bool,
) -> Result<ResourceIdentity, ResourceError> {
    let (path, meta, missing) = resolved(path.as_ref(), allow_missing)?;
    if !((missing && meta.is_dir()) || (!missing && meta.is_file())) {
        return Err(ResourceError::Scope);
    }
    Ok(ResourceIdentity {
        resource_ref: format!("file:{}", path.to_str().ok_or(ResourceError::Scope)?),
        identity: if missing {
            "missing".into()
        } else {
            file_metadata_identity(&meta)?
        },
    })
}
pub fn resource_conflicts(first: &str, second: &str) -> bool {
    if first == second {
        return true;
    }
    // A checkout contains its .git directory in a primary worktree. A claim
    // on that checkout does not implicitly claim Git's shared metadata. Legacy
    // shell scopes and actual file targets inside the common dir do overlap it.
    if let Some(common) = first.strip_prefix("git-common-dir:") {
        if let Some(other) = second.strip_prefix("git-common-dir:") {
            return path_inside(other, common) || path_inside(common, other);
        }
        return second
            .strip_prefix("directory:")
            .or_else(|| second.strip_prefix("file:"))
            .is_some_and(|target| path_inside(target, common));
    }
    if second.starts_with("git-common-dir:") {
        return resource_conflicts(second, first);
    }
    let parse = |s: &str| {
        s.strip_prefix("directory:")
            .map(|p| (true, p.to_owned()))
            .or_else(|| s.strip_prefix("file:").map(|p| (false, p.to_owned())))
    };
    let (Some((ad, a)), Some((bd, b))) = (parse(first), parse(second)) else {
        return first == second;
    };
    if ad && bd {
        path_inside(&a, &b) || path_inside(&b, &a)
    } else if !ad && !bd {
        a == b
    } else if ad {
        path_inside(&b, &a)
    } else {
        path_inside(&a, &b)
    }
}

fn path_inside(child: &str, parent: &str) -> bool {
    child == parent
        || child.strip_prefix(parent).is_some_and(|rest| {
            parent.ends_with(std::path::MAIN_SEPARATOR)
                || rest.starts_with(std::path::MAIN_SEPARATOR)
        })
}
pub fn provider_file_scopes(
    path: impl AsRef<Path>,
) -> Result<Vec<ExecutionResourceScope>, ResourceError> {
    let path = path.as_ref();
    if !path.is_absolute() || path.as_os_str().len() > 8192 {
        return Err(ResourceError::Scope);
    }
    // File Provider input uses path.resolve semantics. Normalize its lexical
    // segments first, then resolve the ancestor of the actual write target.
    // Store admission of checkout and Git scopes uses their physical paths.
    let mut target = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                target.pop();
            }
            Component::CurDir => (),
            component => target.push(component.as_os_str()),
        }
    }
    let (path, _, _) = resolved(&target, true)?;
    Ok(vec![ExecutionResourceScope::File {
        path: path.to_str().ok_or(ResourceError::Scope)?.into(),
    }])
}
fn small_text(path: &Path) -> Result<String, ResourceError> {
    let bytes = crate::files::read(path, 16_384)
        .map_err(|_| ResourceError::Scope)?
        .ok_or(ResourceError::Scope)?;
    Ok(peer_protocol::javascript_trim(
        std::str::from_utf8(&bytes).map_err(|_| ResourceError::Scope)?,
    )
    .into())
}
pub fn provider_execution_scopes(
    path: impl AsRef<Path>,
) -> Result<Vec<ExecutionResourceScope>, ResourceError> {
    let current = resolved(path.as_ref(), false)?.0;
    if !current.is_dir() {
        return Err(ResourceError::Scope);
    }
    let mut scopes = vec![ExecutionResourceScope::Directory {
        path: current.to_str().ok_or(ResourceError::Scope)?.into(),
    }];
    if let Some(common) = git_common_dir(&current)? {
        scopes.push(ExecutionResourceScope::Directory {
            path: common.to_str().ok_or(ResourceError::Scope)?.into(),
        });
    }
    Ok(scopes)
}

pub fn checkout_write_scope(
    path: impl AsRef<Path>,
) -> Result<ExecutionResourceScope, ResourceError> {
    let (root, metadata, _) = resolved(path.as_ref(), false)?;
    if !metadata.is_dir() {
        return Err(ResourceError::Scope);
    }
    let mut checkout = root.as_path();
    while !checkout
        .join(".git")
        .try_exists()
        .map_err(|_| ResourceError::Scope)?
    {
        let Some(parent) = checkout.parent() else {
            checkout = &root;
            break;
        };
        checkout = parent;
    }
    Ok(ExecutionResourceScope::Directory {
        path: checkout.to_str().ok_or(ResourceError::Scope)?.into(),
    })
}

pub fn git_common_dir(path: impl AsRef<Path>) -> Result<Option<PathBuf>, ResourceError> {
    let (mut current, metadata, _) = resolved(path.as_ref(), false)?;
    if !metadata.is_dir() {
        return Err(ResourceError::Scope);
    }
    loop {
        let marker = current.join(".git");
        let exists = match fs::symlink_metadata(&marker) {
            Ok(_) => true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(_) => return Err(ResourceError::Scope),
        };
        if exists {
            let git = if marker.is_dir() {
                marker
            } else {
                let text = small_text(&marker)?;
                let value = text.strip_prefix("gitdir:").ok_or(ResourceError::Scope)?;
                let value = peer_protocol::javascript_trim(value);
                if value.is_empty() || value.contains('\n') {
                    return Err(ResourceError::Scope);
                }
                let value = Path::new(value);
                if value.is_absolute() {
                    value.to_owned()
                } else {
                    current.join(value)
                }
            };
            let common = git.join("commondir");
            let target = match fs::symlink_metadata(&common) {
                Ok(_) => {
                    let value = small_text(&common)?;
                    if value.is_empty() || value.contains('\n') {
                        return Err(ResourceError::Scope);
                    }
                    git.join(value)
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => git,
                Err(_) => return Err(ResourceError::Scope),
            };
            let canonical = fs::canonicalize(target).map_err(|_| ResourceError::Scope)?;
            if !canonical.is_dir() {
                return Err(ResourceError::Scope);
            }
            return Ok(Some(canonical));
        }
        if !current.pop() {
            return Ok(None);
        }
    }
}
pub(super) fn parse_scopes(value: &Value) -> Result<Vec<ExecutionResourceScope>, ResourceError> {
    let raw = value.as_array().ok_or(ResourceError::Scope)?;
    if raw.len() > 32 {
        return Err(ResourceError::Scope);
    }
    raw.iter()
        .map(|v| match normalize_execution_resource_scope(v) {
            Some(s @ ExecutionResourceScope::Directory { .. })
            | Some(s @ ExecutionResourceScope::GitCommonDir { .. })
            | Some(s @ ExecutionResourceScope::File { .. }) => Ok(s),
            _ => Err(ResourceError::Scope),
        })
        .collect()
}
pub(super) fn scope_path(scope: &ExecutionResourceScope) -> Result<&str, ResourceError> {
    match scope {
        ExecutionResourceScope::Directory { path }
        | ExecutionResourceScope::File { path }
        | ExecutionResourceScope::GitCommonDir { path } => Ok(path),
        _ => Err(ResourceError::Scope),
    }
}
pub(super) fn scope_for_ref(reference: &str) -> Option<Value> {
    reference
        .strip_prefix("directory:")
        .map(|path| json!({"kind":"directory","path":path}))
        .or_else(|| {
            reference
                .strip_prefix("file:")
                .map(|path| json!({"kind":"file","path":path}))
        })
        .or_else(|| {
            reference
                .strip_prefix("git-common-dir:")
                .map(|path| json!({"kind":"git_common_dir","path":path}))
        })
}

pub(super) fn git_common_resource(path: &str) -> Result<ResourceIdentity, ResourceError> {
    let mut resource = directory_resource(path, false)?;
    resource
        .resource_ref
        .replace_range(.."directory:".len(), "git-common-dir:");
    Ok(resource)
}

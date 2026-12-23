//! Lexical checks precede any resolution. Handles still have to be opened
//! component-by-component without following links by the consuming provider.
use super::*;

pub(crate) fn ordinary_read(capability: &str) -> bool {
    matches!(
        capability,
        "local.file.read"
            | "local.file.list"
            | "local.file.search"
            | "local.search.aggregate"
            | "local.git.query"
            | "local.image.read"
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
    let path = local(path);
    let home = local(home);
    let lower = path.to_string_lossy().to_lowercase();
    Path::new(&lower).starts_with(home.to_string_lossy().to_lowercase())
        || crate::harness::permissions::protected_runtime_path(&path)
}

pub(crate) fn literal(base: &Path, raw: &str) -> Result<PathBuf, HostError> {
    let denied = HostError("protected_tool_target_denied");
    if raw.chars().any(char::is_control) || raw.starts_with("//") || raw.contains('\\') {
        return Err(denied);
    }
    let path = if let Some(rest) = raw.strip_prefix("~/") {
        if rest.starts_with('/') {
            return Err(denied);
        }
        std::env::home_dir().ok_or(denied)?.join(rest)
    } else {
        base.join(raw)
    };
    let mut normalized = PathBuf::new();
    for component in local(&path).components() {
        if component == std::path::Component::ParentDir {
            if !normalized.starts_with(base)
                || normalized == base
                || !normalized.is_dir()
                || !std::fs::symlink_metadata(&normalized).is_ok_and(|m| !m.is_symlink())
                || crate::harness::permissions::protected_runtime_path(&normalized)
            {
                return Err(denied);
            }
            normalized.pop();
        } else {
            normalized.push(component);
        }
    }
    let path = normalized;
    if !path.is_absolute() {
        return Err(denied);
    }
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

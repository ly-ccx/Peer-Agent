//! Linux `AppImageInstaller` (`#![forbid(unsafe_code)]`, fail-closed `$APPIMAGE`
//! validation, same-directory `fsync` + `0o755` + atomic `rename`, ADR 166 §4.1 #14).
//!
//! All Unix permission APIs are strictly gated behind `#[cfg(unix)]` so the crate
//! compiles cleanly on macOS, Linux, and Windows MSVC alike.

#![forbid(unsafe_code)]

use std::{
    env, fs,
    io::Write as _,
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT_TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Fail-closed validation or IO error returned by [`AppImageInstaller`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppImageError {
    EnvNotSet,
    RelativePath(String),
    TraversalComponent(String),
    NotFound(String),
    SymlinkRejected(String),
    NotRegularFile(String),
    ParentNotWritable(String),
    SourceInvalid(String),
    Io(String),
}

impl std::fmt::Display for AppImageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EnvNotSet => write!(f, "APPIMAGE environment variable is not set"),
            Self::RelativePath(p) => write!(f, "APPIMAGE path must be absolute: {p}"),
            Self::TraversalComponent(p) => {
                write!(
                    f,
                    "APPIMAGE path contains forbidden traversal component: {p}"
                )
            }
            Self::NotFound(p) => write!(f, "APPIMAGE target does not exist: {p}"),
            Self::SymlinkRejected(p) => {
                write!(f, "APPIMAGE target must not be a symlink: {p}")
            }
            Self::NotRegularFile(p) => {
                write!(f, "APPIMAGE target is not a regular file: {p}")
            }
            Self::ParentNotWritable(p) => {
                write!(f, "APPIMAGE parent directory is not writable: {p}")
            }
            Self::SourceInvalid(msg) => write!(f, "verified AppImage source invalid: {msg}"),
            Self::Io(msg) => write!(f, "AppImage installer I/O error: {msg}"),
        }
    }
}

impl std::error::Error for AppImageError {}

/// Successful atomic AppImage replacement receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppImageInstallResult {
    pub installed_path: PathBuf,
    pub restart_executable: PathBuf,
    pub bytes_written: u64,
    pub executable_mode_set: bool,
}

/// Validates an AppImage target path fail-closed before any write or rename:
/// 1. Non-empty path with zero NUL bytes;
/// 2. Zero `..` traversal components (checked before `is_absolute()` so traversal
///    paths fail deterministically as `TraversalComponent` across macOS, Linux, and Windows);
/// 3. Absolute path;
/// 4. Exists on disk and `symlink_metadata` confirms a non-symlink regular file;
/// 5. Parent directory exists and accepts atomic temp-file creation.
pub fn validate_appimage_target(target: &Path) -> Result<PathBuf, AppImageError> {
    let display = target.to_string_lossy().into_owned();
    if display.trim().is_empty() || display.contains('\0') {
        return Err(AppImageError::RelativePath(display));
    }
    for comp in target.components() {
        if matches!(comp, Component::ParentDir) {
            return Err(AppImageError::TraversalComponent(display));
        }
    }
    if !target.is_absolute() {
        return Err(AppImageError::RelativePath(display));
    }

    let meta = fs::symlink_metadata(target).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            AppImageError::NotFound(display.clone())
        } else {
            AppImageError::Io(format!("{display}: {err}"))
        }
    })?;

    if meta.file_type().is_symlink() {
        return Err(AppImageError::SymlinkRejected(display));
    }
    if !meta.file_type().is_file() {
        return Err(AppImageError::NotRegularFile(display));
    }

    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| AppImageError::ParentNotWritable(display.clone()))?;

    // Check parent itself is not a symlink pointing somewhere unexpected only if writable probe fails;
    // verify same-filesystem writability with an exclusive temporary probe file.
    let probe_path = same_dir_temp_path(parent, "probe");
    let probe_file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe_path)
        .map_err(|err| AppImageError::ParentNotWritable(format!("{}: {err}", parent.display())))?;
    drop(probe_file);
    let _ = fs::remove_file(&probe_path);

    Ok(target.to_path_buf())
}

fn same_dir_temp_path(parent: &Path, label: &str) -> PathBuf {
    let seq = NEXT_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    parent.join(format!(
        ".peer-appimage-{label}-{}-{seq}.tmp",
        std::process::id()
    ))
}

/// Pure-Rust Linux AppImage atomic self-updater.
#[derive(Debug, Clone)]
pub struct AppImageInstaller {
    target_path: PathBuf,
}

impl AppImageInstaller {
    /// Constructs an installer from the `$APPIMAGE` environment variable.
    pub fn from_env() -> Result<Self, AppImageError> {
        let raw = env::var_os("APPIMAGE").ok_or(AppImageError::EnvNotSet)?;
        if raw.is_empty() {
            return Err(AppImageError::EnvNotSet);
        }
        Self::new(PathBuf::from(raw))
    }

    /// Constructs and immediately validates an installer targeting `target_path`.
    pub fn new(target_path: PathBuf) -> Result<Self, AppImageError> {
        let validated = validate_appimage_target(&target_path)?;
        Ok(Self {
            target_path: validated,
        })
    }

    pub fn target_path(&self) -> &Path {
        &self.target_path
    }

    /// Atomically replaces the validated `$APPIMAGE` file with `verified_bytes`:
    /// same-directory temp file -> write -> flush -> `fsync` -> `0o755` -> atomic `rename`.
    pub fn install_verified_bytes(
        &self,
        verified_bytes: &[u8],
    ) -> Result<AppImageInstallResult, AppImageError> {
        if verified_bytes.is_empty() {
            return Err(AppImageError::SourceInvalid(
                "verified AppImage payload is empty".to_owned(),
            ));
        }

        // Re-validate immediately before staging to prevent TOCTOU symlink swaps.
        let target = validate_appimage_target(&self.target_path)?;
        let parent = target
            .parent()
            .ok_or_else(|| AppImageError::ParentNotWritable(target.display().to_string()))?;

        let temp_path = same_dir_temp_path(parent, "stage");
        let write_result: Result<bool, AppImageError> = (|| {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp_path)
                .map_err(|err| AppImageError::Io(format!("create staging file: {err}")))?;
            file.write_all(verified_bytes)
                .map_err(|err| AppImageError::Io(format!("write staging file: {err}")))?;
            file.flush()
                .map_err(|err| AppImageError::Io(format!("flush staging file: {err}")))?;
            file.sync_all()
                .map_err(|err| AppImageError::Io(format!("fsync staging file: {err}")))?;
            let mode_set = set_executable_mode(&file)?;
            drop(file);

            // Final symlink guard immediately prior to atomic rename.
            let meta = fs::symlink_metadata(&target)
                .map_err(|err| AppImageError::Io(format!("re-stat target: {err}")))?;
            if meta.file_type().is_symlink() {
                return Err(AppImageError::SymlinkRejected(
                    target.to_string_lossy().into_owned(),
                ));
            }
            if !meta.file_type().is_file() {
                return Err(AppImageError::NotRegularFile(
                    target.to_string_lossy().into_owned(),
                ));
            }

            fs::rename(&temp_path, &target)
                .map_err(|err| AppImageError::Io(format!("atomic rename failed: {err}")))?;
            sync_parent_dir(parent);
            Ok(mode_set)
        })();

        match write_result {
            Ok(executable_mode_set) => Ok(AppImageInstallResult {
                installed_path: target.clone(),
                restart_executable: target,
                bytes_written: verified_bytes.len() as u64,
                executable_mode_set,
            }),
            Err(err) => {
                let _ = fs::remove_file(&temp_path);
                Err(err)
            }
        }
    }

    /// Reads a verified downloaded AppImage file on disk and atomically replaces `$APPIMAGE`.
    pub fn install_verified_file(
        &self,
        verified_file: &Path,
    ) -> Result<AppImageInstallResult, AppImageError> {
        let meta = fs::symlink_metadata(verified_file).map_err(|err| {
            AppImageError::SourceInvalid(format!("{}: {err}", verified_file.display()))
        })?;
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            return Err(AppImageError::SourceInvalid(format!(
                "{} must be a regular file",
                verified_file.display()
            )));
        }
        let bytes = fs::read(verified_file).map_err(|err| {
            AppImageError::SourceInvalid(format!("{}: {err}", verified_file.display()))
        })?;
        self.install_verified_bytes(&bytes)
    }
}

#[cfg(unix)]
fn set_executable_mode(file: &fs::File) -> Result<bool, AppImageError> {
    use std::os::unix::fs::PermissionsExt as _;
    let perms = fs::Permissions::from_mode(0o755);
    file.set_permissions(perms)
        .map_err(|err| AppImageError::Io(format!("chmod 0755 failed: {err}")))?;
    Ok(true)
}

#[cfg(not(unix))]
fn set_executable_mode(_file: &fs::File) -> Result<bool, AppImageError> {
    Ok(false)
}

#[cfg(unix)]
fn sync_parent_dir(parent: &Path) {
    if let Ok(dir) = fs::File::open(parent) {
        let _ = dir.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_parent_dir(_parent: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appimage_installer_atomically_replaces_regular_file_and_sets_0755() {
        let dir = env::temp_dir().join(format!("peer-appimage-unit-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("PeerAgent-x86_64.AppImage");
        fs::write(&target, b"OLD_APPIMAGE_V1").unwrap();

        let installer = AppImageInstaller::new(target.clone()).unwrap();
        let res = installer
            .install_verified_bytes(b"NEW_VERIFIED_APPIMAGE_V2")
            .unwrap();
        assert_eq!(res.installed_path, target);
        assert_eq!(res.restart_executable, target);
        assert_eq!(fs::read(&target).unwrap(), b"NEW_VERIFIED_APPIMAGE_V2");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o755);
            assert!(res.executable_mode_set);
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn appimage_installer_rejects_relative_traversal_directory_and_symlink() {
        let dir = env::temp_dir().join(format!("peer-appimage-neg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        assert!(matches!(
            validate_appimage_target(Path::new("relative/Peer.AppImage")),
            Err(AppImageError::RelativePath(_))
        ));
        assert!(matches!(
            validate_appimage_target(Path::new("/tmp/../etc/passwd")),
            Err(AppImageError::TraversalComponent(_))
        ));
        assert!(matches!(
            validate_appimage_target(&dir.join("..").join("escape.AppImage")),
            Err(AppImageError::TraversalComponent(_))
        ));
        assert!(matches!(
            validate_appimage_target(&dir),
            Err(AppImageError::NotRegularFile(_))
        ));
        assert!(matches!(
            validate_appimage_target(&dir.join("missing.AppImage")),
            Err(AppImageError::NotFound(_))
        ));

        #[cfg(unix)]
        {
            let real = dir.join("real.AppImage");
            let link = dir.join("link.AppImage");
            fs::write(&real, b"ELF").unwrap();
            std::os::unix::fs::symlink(&real, &link).unwrap();
            assert!(matches!(
                validate_appimage_target(&link),
                Err(AppImageError::SymlinkRejected(_))
            ));
        }

        let _ = fs::remove_dir_all(&dir);
    }
}

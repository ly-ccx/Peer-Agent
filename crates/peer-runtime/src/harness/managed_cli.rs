//! One private executable alias per attempt. Never resolve a caller's PATH.
use same_file::Handle;
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    sync::OnceLock,
};

struct Core {
    path: PathBuf,
    identity: Handle,
}
static CORE: OnceLock<Option<Core>> = OnceLock::new();
/// An in-process RPC harness has no shipping CLI. Pin its own executable only
/// for the transport fixture, so tests can assert identity without searching PATH.
#[cfg(feature = "test-fixtures")]
pub fn pin_control_test_harness() {
    CORE.get_or_init(|| {
        let path = env::current_exe().ok()?.canonicalize().ok()?;
        Some(Core {
            identity: Handle::from_path(&path).ok()?,
            path,
        })
    });
}

pub fn freeze_core_executable() {
    CORE.get_or_init(|| {
        let path = env::current_exe().ok()?.canonicalize().ok()?;
        if !cfg!(test) && path.file_stem()? != "peer-native" {
            return None;
        }
        Some(Core {
            identity: Handle::from_path(&path).ok()?,
            path,
        })
    });
}
pub(super) struct Alias {
    dir: tempfile::TempDir,
}
impl Alias {
    pub(super) fn create() -> io::Result<Self> {
        freeze_core_executable();
        let core = CORE
            .get()
            .and_then(Option::as_ref)
            .ok_or_else(|| io::Error::other("runtime_core_identity_unavailable"))?;
        let dir = tempfile::Builder::new().prefix("peer-cli-").tempdir()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};
            fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700))?;
            symlink(&core.path, dir.path().join("peer"))?;
        }
        #[cfg(windows)]
        fs::hard_link(&core.path, dir.path().join("peer.exe"))?;
        let alias = Self { dir };
        if Handle::from_path(alias.path())? != core.identity {
            return Err(io::Error::other("runtime_core_identity_changed"));
        }
        Ok(alias)
    }
    pub(super) fn path(&self) -> PathBuf {
        self.dir
            .path()
            .join(if cfg!(windows) { "peer.exe" } else { "peer" })
    }
    pub(super) fn bin(&self) -> &Path {
        self.dir.path()
    }
}

/// Check the opened handle before reading. Never follow links or wait on FIFOs.
pub fn open_managed_input(root: &Path, path: &Path) -> Option<fs::File> {
    let root = root.canonicalize().ok()?;
    let target = super::runtime_file_target(&root, path)?;
    if !target.starts_with(&root)
        || super::permissions::protected_runtime_path(&target)
        || !target.is_file()
    {
        return None;
    }
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(
            (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
        );
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(0x00200000);
    }
    let file = opts.open(&target).ok()?;
    if !file.metadata().ok()?.is_file()
        || super::runtime_file_target(&root, path)? != target
        || Handle::from_file(file.try_clone().ok()?).ok()? != Handle::from_path(&target).ok()?
    {
        return None;
    }
    Some(file)
}

#[cfg(all(test, unix))]
#[test]
fn file_input_requires_a_single_regular_workspace_file() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().join("workspace");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("note"), "中文\r\n").unwrap();
    assert!(open_managed_input(&root, Path::new("note")).is_some());
    let other = dir.path().join("outer");
    fs::write(&other, "outside").unwrap();
    symlink(&other, root.join("link")).unwrap();
    fs::write(root.join(".env"), "data").unwrap();
    fs::hard_link(&other, root.join("hard")).unwrap();
    for p in ["link", "hard", "../outer", "/dev/null", ".env", "."] {
        assert!(open_managed_input(&root, Path::new(p)).is_none(), "{p}");
    }
}

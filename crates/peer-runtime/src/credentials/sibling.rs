use super::CredentialError::{self, Denied, NotFound};
use std::{
    fs,
    path::{Path, PathBuf},
};
type Result<T> = std::result::Result<T, CredentialError>;

pub(super) fn regular(path: &Path) -> Result<()> {
    let m = fs::symlink_metadata(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            NotFound
        } else {
            Denied
        }
    })?;
    let parent = path.parent().ok_or(Denied)?;
    let dir = fs::symlink_metadata(parent).map_err(|_| Denied)?;
    if !path.is_absolute()
        || !m.is_file()
        || !dir.is_dir()
        || path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(Denied);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if m.mode() & 0o111 == 0 || m.uid() != dir.uid() || (m.mode() | dir.mode()) & 0o022 != 0 {
            return Err(Denied);
        }
    }
    Ok(())
}

// A concurrent authenticated move may invalidate the first lookup. Never replay a request.
pub(super) fn checked_path(mut resolve: impl FnMut() -> Result<PathBuf>) -> Result<PathBuf> {
    let mut check = || {
        let path = resolve()?;
        regular(&path)?;
        Ok(path)
    };
    match check() {
        Err(NotFound) => check(),
        result => result,
    }
}

pub(super) fn current_native() -> Result<PathBuf> {
    #[cfg(target_os = "macos")]
    if let Some(path) = mac::bound_native()? {
        return Ok(path);
    }
    std::env::current_exe().map_err(|_| Denied)
}

pub(super) fn resolve(exe: &Path, override_path: Option<PathBuf>) -> Result<PathBuf> {
    let dir = exe.parent().ok_or(Denied)?;
    if let Some(p) = override_path {
        if !cfg!(any(debug_assertions, feature = "test-fixtures"))
            || dir.ends_with("Resources/bin")
            || !p.is_absolute()
            || !matches!(
                p.file_stem().and_then(|name| name.to_str()),
                Some(
                    "vault-fixture"
                        | "helper-test-fixture"
                        | "credential-helper"
                        | "peer-credential-helper"
                )
            )
        {
            return Err(Denied);
        }
        return Ok(p);
    }
    #[cfg(target_os = "macos")]
    if dir.ends_with("Resources/bin") {
        return mac::bound_helper();
    }
    Ok(dir.join(format!(
        "peer-credential-helper{}",
        std::env::consts::EXE_SUFFIX
    )))
}

#[cfg(target_os = "macos")]
pub mod mac {
    use super::*;
    use std::{process::Command, sync::Mutex};
    #[derive(Clone, PartialEq)]
    struct Binding {
        host: PathBuf,
        pid: u32,
        host_hash: String,
        native_hash: String,
        helper_hash: String,
    }
    static BINDING: Mutex<Option<Binding>> = Mutex::new(None);
    fn run(tool: &str, args: &[&str], p: &Path) -> Result<String> {
        let r = Command::new(tool)
            .args(args)
            .arg(p)
            .output()
            .map_err(|_| Denied)?;
        if !r.status.success() {
            return Err(Denied);
        }
        Ok(String::from_utf8_lossy(&[r.stdout, r.stderr].concat()).into_owned())
    }
    fn hash(p: &Path, id: &str) -> Result<String> {
        regular(p)?;
        if fs::canonicalize(p).map_err(|_| Denied)? != p {
            return Err(Denied);
        }
        let info = run("/usr/bin/codesign", &["-dv", "--verbose=4"], p)?;
        let digest = info
            .lines()
            .find_map(|s| s.strip_prefix("CDHash="))
            .filter(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .map(str::to_owned)
            .ok_or(Denied)?;
        let requirement = format!(
            "=anchor apple generic and certificate leaf[subject.OU] = \"82672N97RP\" and identifier \"{id}\" and cdhash H\"{digest}\""
        );
        run(
            "/usr/bin/codesign",
            &["--verify", "--strict", "-R", &requirement],
            p,
        )?;
        let arch = if cfg!(target_arch = "aarch64") {
            "arm64"
        } else {
            "x86_64"
        };
        if run("/usr/bin/lipo", &["-archs"], p)?.trim() != arch {
            return Err(Denied);
        }
        Ok(digest)
    }
    pub(crate) fn loaded(pid: u32, hash: &str) -> Result<()> {
        run(
            "/usr/bin/codesign",
            &["-v", "-R", &format!("=cdhash H\"{hash}\"")],
            Path::new(&pid.to_string()),
        )
        .map(|_| ())
    }
    fn bin(host: &Path) -> Result<PathBuf> {
        if !host.ends_with("Contents/MacOS/Peer Agent") {
            return Err(Denied);
        }
        Ok(host
            .parent()
            .and_then(Path::parent)
            .ok_or(Denied)?
            .join("Resources/bin"))
    }
    fn image(pid: u32, suffix: &str) -> Result<PathBuf> {
        // Finder may start us without a UTF-8 locale. Ask the kernel for
        // the executable, never parse a locale-escaped list of mapped files.
        let pid = i32::try_from(pid).map_err(|_| Denied)?;
        if pid == 0 {
            return Err(Denied);
        }
        let path = PathBuf::from(libproc::proc_pid::pidpath(pid).map_err(|_| Denied)?);
        if !path.is_absolute()
            || !path.ends_with(suffix)
            || fs::canonicalize(&path).map_err(|_| Denied)? != path
        {
            return Err(Denied);
        }
        Ok(path)
    }

    #[test]
    fn live_image_tracks_move_and_refuses_untrusted_siblings() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::os::unix::fs::{PermissionsExt, symlink};
        use std::process::{Child, Stdio};
        use std::sync::mpsc;
        use std::time::Duration;

        struct ChildGuard(Child);
        impl Drop for ChildGuard {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }

        const HOLD_ENV: &str = "PEER_TEST_SIBLING_HOLD";
        const READY_MARKER: &str = "PEER_SIBLING_READY";
        if std::env::var_os(HOLD_ENV).is_some() {
            // Exercise the Core's lookup even on a UTF-8 developer machine.
            assert_eq!(
                image(std::process::id(), "Contents/Resources/bin/peer-native").unwrap(),
                std::env::current_exe().unwrap().canonicalize().unwrap()
            );
            // Under RUST_TEST_THREADS=1 libtest writes `test <name> ... ` without a
            // trailing newline before running the test body. Emit a leading newline so
            // the marker always lands on its own line regardless of test-thread mode.
            println!("\n{READY_MARKER}");
            let _ = std::io::stdout().flush();
            let mut buf = Vec::new();
            let _ = std::io::stdin().read_to_end(&mut buf);
            return;
        }

        let tmp = tempfile::tempdir().unwrap();
        fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let old = root.join("old/Peer 真实数据.app");
        let moved = root.join("已移动/Renamed App.app");
        let suffix = "Contents/Resources/bin/peer-native";
        let native = old.join(suffix);
        fs::create_dir_all(native.parent().unwrap()).unwrap();
        fs::create_dir_all(moved.parent().unwrap()).unwrap();
        fs::set_permissions(native.parent().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(moved.parent().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
        // Copy our own native test executable (plain arm64/x86_64) instead of an
        // Apple platform arm64e binary like `/bin/sleep`, which AMFI on macOS 15
        // terminates with SIGKILL once re-signed ad-hoc.
        let current_exe = std::env::current_exe().unwrap();
        fs::copy(&current_exe, &native).unwrap();
        fs::set_permissions(&native, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            Command::new("/usr/bin/codesign")
                .args(["--force", "--sign", "-"])
                .arg(&native)
                .status()
                .unwrap()
                .success()
        );
        let mut guard = ChildGuard(
            Command::new(&native)
                .args([
                    "--exact",
                    "credentials::sibling::mac::live_image_tracks_move_and_refuses_untrusted_siblings",
                    "--nocapture",
                ])
                .env(HOLD_ENV, "1")
                .env_remove("LANG")
                .env("LC_ALL", "C")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let stdin = guard.0.stdin.take().unwrap();
        let stdout = guard.0.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            let mut ready = false;
            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                if line.contains(READY_MARKER) {
                    ready = true;
                    break;
                }
                line.clear();
            }
            let _ = tx.send(ready);
        });
        let ready = rx
            .recv_timeout(Duration::from_secs(15))
            .expect("timed out waiting for relocated helper child to signal ready");
        assert!(
            ready,
            "relocated helper child exited before signaling ready"
        );
        assert_eq!(image(0, suffix), Err(Denied));
        assert_eq!(image(u32::MAX, suffix), Err(Denied));
        assert_eq!(
            image(guard.0.id(), "Contents/MacOS/Peer Agent"),
            Err(Denied)
        );
        let first = image(guard.0.id(), suffix);
        fs::rename(&old, &moved).unwrap();
        fs::remove_dir(root.join("old")).unwrap();
        let second = image(guard.0.id(), suffix);
        drop(stdin);
        drop(guard);
        assert_eq!(first.unwrap(), native);
        let current = second.unwrap();
        assert_eq!(current, moved.join(suffix));
        let helper = current.with_file_name("peer-credential-helper");
        fs::copy(&current, &helper).unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o755)).unwrap();
        regular(&helper).unwrap();
        assert_eq!(verify(&helper), Err(Denied)); // wrong signing identity
        fs::write(&helper, b"tampered").unwrap();
        assert_eq!(verify(&helper), Err(Denied));
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(regular(&helper), Err(Denied));
        fs::remove_file(&helper).unwrap();
        symlink("/bin/sleep", &helper).unwrap();
        assert_eq!(regular(&helper), Err(Denied));
        assert_eq!(verify(&helper), Err(Denied));
        assert_eq!(
            regular(&current.parent().unwrap().join("../bin/peer-native")),
            Err(Denied)
        );
    }

    pub fn bind(host: &Path, pid: u32, expected: &str) -> Result<String> {
        let dir = bin(host)?;
        if image(pid, "Contents/MacOS/Peer Agent")? != host
            || image(std::process::id(), "Contents/Resources/bin/peer-native")?
                != dir.join("peer-native")
        {
            return Err(Denied);
        }
        let contents = dir.parent().and_then(Path::parent).ok_or(Denied)?;
        let app = contents.parent().ok_or(Denied)?;
        let h = hash(host, crate::credentials::DESKTOP_BUNDLE_ID)?;
        loaded(pid, &h)?;
        run("/usr/bin/codesign", &["--verify", "--strict"], app)?;
        if run(
            "/usr/libexec/PlistBuddy",
            &["-c", "Print :CFBundleShortVersionString"],
            &contents.join("Info.plist"),
        )?
        .trim()
            != env!("CARGO_PKG_VERSION")
        {
            return Err(Denied);
        }
        let n = hash(&dir.join("peer-native"), "peer-native")?;
        if n != expected {
            return Err(Denied);
        }
        loaded(std::process::id(), &n)?;
        let helper_hash = hash(
            &dir.join("peer-credential-helper"),
            "peer-credential-helper",
        )?;
        let next = Binding {
            host: host.into(),
            pid,
            host_hash: h,
            native_hash: n.clone(),
            helper_hash,
        };
        let mut slot = BINDING.lock().map_err(|_| Denied)?;
        if let Some(old) = slot.as_ref()
            && (old.host_hash != next.host_hash
                || old.native_hash != next.native_hash
                || old.helper_hash != next.helper_hash)
        {
            return Err(Denied);
        }
        *slot = Some(next);
        Ok(n)
    }
    pub(super) fn bound_native() -> Result<Option<PathBuf>> {
        let Some(binding) = BINDING.lock().map_err(|_| Denied)?.clone() else {
            return Ok(None);
        };
        let native = image(std::process::id(), "Contents/Resources/bin/peer-native")?;
        if native != bin(&binding.host)?.join("peer-native") {
            // A background lookup can precede the next authenticated RPC rebind.
            let host = image(binding.pid, "Contents/MacOS/Peer Agent")?;
            bind(&host, binding.pid, &binding.native_hash)?;
        }
        Ok(Some(native))
    }
    pub(super) fn bound_helper() -> Result<PathBuf> {
        let binding = BINDING.lock().map_err(|_| Denied)?.clone().ok_or(Denied)?;
        Ok(bin(&binding.host)?.join("peer-credential-helper"))
    }
    pub(crate) fn verify(path: &Path) -> Result<String> {
        use std::os::unix::fs::MetadataExt;
        use std::os::unix::fs::OpenOptionsExt;
        let file = fs::File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
            .map_err(|_| Denied)?;
        let before = file.metadata().map_err(|_| Denied)?;
        let h = hash(path, "peer-credential-helper")?;
        if let Some(b) = BINDING.lock().map_err(|_| Denied)?.as_ref()
            && (h != b.helper_hash || path != bin(&b.host)?.join("peer-credential-helper"))
        {
            return Err(Denied);
        }
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut &file, &mut bytes).map_err(|_| Denied)?;
        let after = fs::symlink_metadata(path).map_err(|_| Denied)?;
        if (
            before.dev(),
            before.ino(),
            before.ctime(),
            before.ctime_nsec(),
        ) != (after.dev(), after.ino(), after.ctime(), after.ctime_nsec())
        {
            return Err(Denied);
        }
        let version = concat!("peer-helper-version:", env!("CARGO_PKG_VERSION"), "!");
        if !bytes
            .windows(version.len())
            .any(|w| w == version.as_bytes())
        {
            return Err(Denied);
        }
        Ok(h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_sibling_gets_only_one_refresh() {
        let mut calls = 0;
        assert_eq!(
            checked_path(|| {
                calls += 1;
                Err(NotFound)
            }),
            Err(NotFound)
        );
        assert_eq!(calls, 2);
        assert_eq!(
            checked_path(|| {
                calls += 1;
                Err(Denied)
            }),
            Err(Denied)
        );
        assert_eq!(calls, 3);
    }

    #[test]
    fn bundle_never_trusts_override_or_relative_search() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(
            resolve(
                &root.path().join("Resources/bin/peer-native"),
                Some(root.path().join("fake"))
            ),
            Err(Denied)
        );
        assert_eq!(
            resolve(&root.path().join("peer-native"), Some("fake".into())),
            Err(Denied)
        );
    }
}

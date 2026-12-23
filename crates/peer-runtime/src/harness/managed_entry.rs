//! An npm shim identifies a package entry. Never execute Windows shell wrappers.
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

fn format_ok(bytes: &[u8], os: &str, arch: &str) -> bool {
    let arm = arch == "aarch64";
    if !arm && arch != "x86_64" {
        return false;
    }
    if os == "windows" {
        if bytes.len() < 64 || !bytes.starts_with(b"MZ") {
            return false;
        }
        let at = u32::from_le_bytes(bytes[60..64].try_into().unwrap()) as usize;
        return bytes.get(at..at + 4) == Some(b"PE\0\0")
            && bytes.get(at + 4..at + 6) == Some(if arm { &[0x64, 0xaa] } else { &[0x64, 0x86] });
    }
    if bytes.starts_with(b"#!/") {
        return bytes.get(3).is_some_and(|c| c.is_ascii_alphanumeric());
    }
    if os == "linux" {
        return bytes.starts_with(b"\x7fELF\x02\x01")
            && bytes.get(18..20) == Some(if arm { &[183, 0] } else { &[62, 0] });
    }
    let cpu: u32 = if arm { 0x0100000c } else { 0x01000007 };
    if bytes.starts_with(&[0xcf, 0xfa, 0xed, 0xfe]) {
        return bytes.get(4..8) == Some(&cpu.to_le_bytes());
    }
    if bytes.len() >= 8 && bytes.starts_with(&[0xca, 0xfe, 0xba]) && matches!(bytes[3], 0xbe | 0xbf)
    {
        let n = u32::from_be_bytes(bytes[4..8].try_into().unwrap()) as usize;
        let stride = if bytes[3] == 0xbe { 20 } else { 32 };
        return n <= 32
            && bytes.len() >= 8 + n * stride
            && bytes[8..]
                .chunks_exact(stride)
                .take(n)
                .any(|entry| entry[..4] == cpu.to_be_bytes());
    }
    false
}

pub(super) fn checked(root: &Path, path: &Path) -> Option<PathBuf> {
    let target = path.canonicalize().ok()?;
    if !target.starts_with(root.canonicalize().ok()?) || !target.is_file() {
        return None;
    }
    let ext = target
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(ext.as_str(), "cmd" | "bat" | "ps1") {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if target.metadata().ok()?.permissions().mode() & 0o111 == 0 {
            return None;
        }
    }
    #[cfg(windows)]
    match ext.as_str() {
        "js" | "cjs" | "mjs" => return Some(target),
        "exe" => {}
        _ => return None,
    }
    let file = fs::File::open(&target).ok()?;
    let mut head = Vec::new();
    file.take(8192).read_to_end(&mut head).ok()?;
    format_ok(&head, std::env::consts::OS, std::env::consts::ARCH).then_some(target)
}

pub(super) fn npm(root: &Path, shim: &Path, package: &str) -> Option<PathBuf> {
    if shim.parent() != Some(root.join("node_modules/.bin").as_path())
        || !shim.is_file()
        || !shim
            .canonicalize()
            .ok()?
            .starts_with(root.canonicalize().ok()?)
    {
        return None;
    }
    #[cfg(unix)]
    {
        let _ = package;
        checked(root, shim)
    }
    #[cfg(windows)]
    {
        let dir = root
            .join("node_modules")
            .join(super::installer::package_dir(package));
        let manifest = dir.join("package.json").canonicalize().ok()?;
        if !manifest.starts_with(root.canonicalize().ok()?) {
            return None;
        }
        let json: serde_json::Value = serde_json::from_slice(&fs::read(manifest).ok()?).ok()?;
        let bin = &json["bin"];
        let entry = bin
            .as_str()
            .or_else(|| bin[shim.file_stem()?.to_str()?].as_str())?;
        checked(root, &dir.join(entry))
    }
}

pub(super) fn resolve(path: &Path) -> Option<Result<PathBuf, &'static str>> {
    let bin = path.parent()?;
    if !bin.ends_with("node_modules/.bin") {
        return None;
    }
    let root = bin.parent()?.parent()?;
    let family = root.parent()?;
    if !family.parent()?.ends_with("runtimes/managed") {
        return None;
    }
    let resolve = || {
        let id = family.file_name()?.to_str()?;
        let marker: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join(".peer-installed.json")).ok()?).ok()?;
        if marker["manifestId"] != id || Path::new(marker["binaryPath"].as_str()?) != path {
            return None;
        }
        if id == "omp" && path.file_stem()?.eq_ignore_ascii_case("omp") {
            return npm(root, path, "@oh-my-pi/pi-coding-agent");
        }
        let plan = crate::manifest::install_plan::plan_for_host(id)?;
        let crate::manifest::install_plan::PlanKind::Npm { package, .. } = plan.kind else {
            return None;
        };
        npm(root, path, &package)
    };
    Some(resolve().ok_or("runtime_invalid_binary_override"))
}

#[test]
fn platform_headers() {
    assert!(format_ok(
        &[0xcf, 0xfa, 0xed, 0xfe, 12, 0, 0, 1],
        "macos",
        "aarch64"
    ));
    assert!(!format_ok(b"MZ", "macos", "aarch64"));
    assert!(format_ok(b"#!/usr/bin/env node", "linux", "x86_64"));
    let mut elf = [0; 20];
    elf[..6].copy_from_slice(b"\x7fELF\x02\x01");
    elf[18] = 62;
    assert!(format_ok(&elf, "linux", "x86_64"));
    let mut pe = [0; 128];
    pe[..2].copy_from_slice(b"MZ");
    pe[60] = 64;
    pe[64..70].copy_from_slice(b"PE\0\0\x64\x86");
    assert!(format_ok(&pe, "windows", "x86_64"));
    assert!(!format_ok(&pe, "windows", "aarch64"));
}

#[cfg(unix)]
#[test]
fn managed_shim_checks_target_not_suffix() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("managed");
    let bin = root.join("node_modules/.bin");
    fs::create_dir_all(&bin).unwrap();
    let target = root.join("claude.exe");
    let shim = bin.join("claude");
    symlink(&target, &shim).unwrap();
    fs::copy("/bin/sh", &target).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        npm(&root, &shim, "claude"),
        Some(target.canonicalize().unwrap())
    );
    fs::write(&target, b"MZ").unwrap();
    assert_eq!(npm(&root, &shim, "claude"), None);
    fs::remove_file(&target).unwrap();
    symlink(std::env::current_exe().unwrap(), &target).unwrap();
    assert_eq!(npm(&root, &shim, "claude"), None);
}

#[cfg(windows)]
#[test]
fn windows_managed_shims_resolve_package_entries_and_recheck_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("runtimes/managed/claude_code/fixture");
    let bin = root.join("node_modules/.bin");
    let package = root.join("node_modules/@anthropic-ai/claude-code");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(package.join("bin")).unwrap();
    let manifest = package.join("package.json");
    let marker = root.join(".peer-installed.json");
    let native = package.join("bin/claude.exe");
    let script = package.join("bin/cli.js");
    fs::copy(std::env::current_exe().unwrap(), &native).unwrap();
    fs::write(&script, "console.log(1)").unwrap();
    let outside = tmp.path().join("outside.js");
    fs::write(&outside, "console.log(2)").unwrap();
    for suffix in ["cmd", "ps1"] {
        let shim = bin.join(format!("claude.{suffix}"));
        fs::write(&shim, "must not execute").unwrap();
        fs::write(
            &marker,
            serde_json::json!({"manifestId":"claude_code","binaryPath":shim}).to_string(),
        )
        .unwrap();
        for entry in [&native, &script] {
            let relative = entry.strip_prefix(&package).unwrap();
            fs::write(
                &manifest,
                serde_json::json!({"bin":{"claude":relative}}).to_string(),
            )
            .unwrap();
            assert_eq!(resolve(&shim), Some(Ok(entry.canonicalize().unwrap())));
        }
        fs::write(
            &manifest,
            serde_json::json!({"bin":{"claude":outside}}).to_string(),
        )
        .unwrap();
        assert_eq!(resolve(&shim), Some(Err("runtime_invalid_binary_override")));
    }
}

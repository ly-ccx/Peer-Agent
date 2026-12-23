//! Interpreter and companion preflights use the same finite, contained CLI host as --version.
use super::{
    VERSION_PROBE_BUDGET,
    cli_resolve::{self, ResolvedLaunch},
    instance::{version_at_least, version_from_output},
    managed_entry, probe_trace,
    process::{CliEnvironment, ManagedCli},
};
use crate::manifest::ManifestCatalog;
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

pub(super) fn uses_bun(entry: &Path) -> bool {
    let mut head = [0; 128];
    let Ok(n) = fs::File::open(entry).and_then(|mut f| f.read(&mut head)) else {
        return false;
    };
    head[..n].split(|b| *b == b'\n').next().is_some_and(|line| {
        line.starts_with(b"#!")
            && line
                .split(|b| b.is_ascii_whitespace() || *b == b'/')
                .any(|word| word == b"bun")
    })
}
pub(super) fn adapter_version(entry: &Path) -> Option<String> {
    let dir = entry
        .ancestors()
        .find(|p| p.ends_with("node_modules/pi-acp"))?;
    let meta: serde_json::Value =
        serde_json::from_reader(fs::File::open(dir.join("package.json")).ok()?.take(65536)).ok()?;
    let version = meta["version"].as_str()?;
    (meta["name"] == "pi-acp" && version_at_least(version, "0.0.35") && version.len() <= 48)
        .then(|| version.to_owned())
}
pub(super) fn bundled_pi(root: &Path) -> Option<PathBuf> {
    let shim = root.join(if cfg!(windows) {
        "node_modules/.bin/pi.cmd"
    } else {
        "node_modules/.bin/pi"
    });
    let entry = managed_entry::npm(root, &shim, crate::manifest::install_plan::PI_CLI)?;
    let pkg = root.join("node_modules/@earendil-works/pi-coding-agent");
    if !entry.starts_with(pkg.canonicalize().ok()?) {
        return None;
    }
    #[cfg(windows)]
    return Some(shim);
    #[cfg(unix)]
    Some(entry)
}

pub(super) async fn pi_launch(path: &Path) -> Result<ResolvedLaunch, &'static str> {
    #[cfg(windows)]
    let path = if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd"))
    {
        let root = path
            .ancestors()
            .nth(3)
            .ok_or("runtime_missing_companion_cli")?;
        managed_entry::npm(root, path, crate::manifest::install_plan::PI_CLI)
            .ok_or("runtime_missing_companion_cli")?
    } else {
        path.to_owned()
    };
    cli_resolve::resolve_spec(
        &ManifestCatalog::get("pi").unwrap().discovery,
        Some(path.to_owned()),
    )
    .await
}
async fn version(launch: &ResolvedLaunch) -> Result<String, &'static str> {
    let dir = tempfile::tempdir().map_err(|_| "runtime_probe_directory")?;
    let bytes = ManagedCli::collect(
        launch,
        &["--version"],
        dir.path(),
        VERSION_PROBE_BUDGET,
        1024,
        "runtime_invalid_version",
        CliEnvironment::Acp(None),
    )
    .await?;
    version_from_output(
        &ManifestCatalog::get("pi").unwrap().discovery,
        std::str::from_utf8(&bytes).map_err(|_| "runtime_invalid_version")?,
    )
    .map(str::to_owned)
}
pub(super) async fn verify_pi(launch: &ResolvedLaunch) -> Result<String, &'static str> {
    let v = version(launch).await?;
    if !version_at_least(&v, "0.81.0") {
        return Err("runtime_companion_too_old");
    }
    Ok(v)
}
pub(super) async fn bind(
    id: &str,
    entry: &Path,
    launch: &mut ResolvedLaunch,
) -> Result<(), &'static str> {
    if id == "omp" && uses_bun(entry) {
        probe_trace::stage("interpreter");
        let bun = std::env::split_paths(&launch.effective_path)
            .map(|d| d.join(if cfg!(windows) { "bun.exe" } else { "bun" }))
            .find(|p| p.is_absolute() && p.is_file())
            .ok_or("runtime_missing_interpreter_bun")?;
        let runtime =
            cli_resolve::resolve_spec(&ManifestCatalog::get("omp").unwrap().discovery, Some(bun))
                .await?;
        if !version_at_least(&version(&runtime).await?, "1.4.4") {
            return Err("runtime_interpreter_too_old");
        }
    }
    if id == "pi" {
        probe_trace::stage("companion_cli");
        let managed = entry
            .ancestors()
            .find(|p| p.ends_with("node_modules/pi-acp"))
            .and_then(|p| p.parent()?.parent());
        let cli = managed
            .and_then(bundled_pi)
            .or_else(|| cli_resolve::locate_host_tool("pi"))
            .ok_or("runtime_missing_companion_cli")?;
        if cli.canonicalize().ok() == entry.canonicalize().ok() {
            return Err("runtime_missing_companion_cli");
        }
        let main = pi_launch(&cli).await?;
        probe_trace::companion(verify_pi(&main).await?);
        launch.pi_command = Some(cli);
    }
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn bun_preflight_uses_only_effective_path_and_version() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let entry = dir.path().join("omp");
    fs::write(&entry, "#!/usr/bin/env bun\n").unwrap();
    let mut launch = cli_resolve::fixture_launch(Path::new("/bin/sh"));
    launch.effective_path = dir.path().as_os_str().into();
    assert_eq!(
        bind("omp", &entry, &mut launch).await,
        Err("runtime_missing_interpreter_bun")
    );
    let bun = dir.path().join("bun");
    fs::write(&bun, "#!/bin/sh\necho 1.4.3").unwrap();
    fs::set_permissions(&bun, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        bind("omp", &entry, &mut launch).await,
        Err("runtime_interpreter_too_old")
    );
    fs::write(&bun, "#!/bin/sh\necho 1.4.4").unwrap();
    bind("omp", &entry, &mut launch).await.unwrap();
}

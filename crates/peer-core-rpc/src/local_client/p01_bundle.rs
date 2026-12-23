//! Pure-Rust macOS P01 signed-bundle identity collector and verifier.
//!
//! Mirrors `apps/desktop/electron/main/signed-bundle.cjs` and
//! `crates/peer-runtime/src/credentials/sibling.rs` in strictly safe Rust:
//! - Returns `Ok(None)` safely outside a macOS `.app/Contents/MacOS/` bundle
//!   (for example during `cargo test`, standalone CLI runs, or non-macOS hosts).
//! - Inside a `.app/Contents/MacOS/` bundle on macOS, enforces fail-closed
//!   verification of `Contents/MacOS/<host>`, `Contents/Resources/bin/peer-native`,
//!   and `Contents/Resources/bin/peer-credential-helper`: regular non-symlink
//!   executables, same owner, non-writable by group/others, matching `lipo -archs`,
//!   `codesign --verify --strict`, Team OU, bundle/binary Identifiers, `CDHash`,
//!   `Info.plist` version, and the embedded helper version marker.

use super::LocalCoreError;
use std::{
    fs,
    path::{Component, Path, PathBuf},
};

/// Canonical P01 bundle identity payload matching `server.rs` `core.initialize`
/// and `core.rebindBundle` (`executable`, `resources`, `nativeCdhash`).
pub use crate::protocol::BundleIdentity;

/// Production Apple Developer Team OU for Peer Agent signed macOS bundles.
pub const DEFAULT_MACOS_TEAM_OU: &str = "82672N97RP";
/// Expected macOS code signing identifier for the desktop host binary.
pub const HOST_BUNDLE_IDENTIFIER: &str = "com.peeragent.desktop";
/// Expected macOS code signing identifier for bundled `peer-native`.
pub const NATIVE_BINARY_IDENTIFIER: &str = "peer-native";
/// Expected macOS code signing identifier for bundled `peer-credential-helper`.
pub const HELPER_BINARY_IDENTIFIER: &str = "peer-credential-helper";

/// Resolved sibling paths inside a macOS `.app` bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundlePaths {
    pub app_bundle: PathBuf,
    pub contents: PathBuf,
    pub executable: PathBuf,
    pub resources: PathBuf,
    pub native: PathBuf,
    pub helper: PathBuf,
    pub info_plist: PathBuf,
}

/// Filesystem identity fingerprint `(dev, ino, ctime_ns)` for a single bundle binary,
/// matching `apps/desktop/electron/main/signed-bundle.cjs:56-61`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileFingerprint {
    pub dev: u64,
    pub ino: u64,
    pub ctime_ns: i128,
}

/// Cached O(1) stat fingerprint across the three P01 bundle binaries
/// (`Contents/MacOS/<host>`, `Contents/Resources/bin/peer-native`, and
/// `Contents/Resources/bin/peer-credential-helper`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BundleFingerprint {
    pub executable: FileFingerprint,
    pub native: FileFingerprint,
    pub helper: FileFingerprint,
}

/// Verified macOS `.app` bundle identity together with its verified CDHashes
/// and filesystem fingerprint for runtime relocation/rename detection.
#[derive(Debug, Clone, PartialEq)]
pub struct VerifiedBundleRecord {
    pub identity: BundleIdentity,
    pub host_cdhash: Option<String>,
    pub helper_cdhash: Option<String>,
    pub fingerprint: BundleFingerprint,
}

/// Outcome returned by [`super::LocalCoreClient::verify_or_rebind_bundle`].
#[derive(Debug, Clone, PartialEq)]
pub enum BundleRebindOutcome {
    /// Process is not running inside a signed macOS `.app` bundle (dev/CLI/non-macOS).
    NotBundled,
    /// Cached `(dev, ino, ctime_ns)` fingerprint matched via O(1) `lstat`; no rebind needed.
    Unchanged { executable: PathBuf },
    /// Runtime `.app` move/rename detected, new location strictly re-verified with matching
    /// CDHashes, and `core.rebindBundle` succeeded.
    Rebound {
        previous_executable: PathBuf,
        identity: BundleIdentity,
    },
}

/// Computes the `(dev, ino, ctime_ns)` filesystem fingerprint of a regular executable
/// after verifying non-symlink/ownership/permission invariants.
pub fn compute_file_fingerprint(path: &Path) -> Result<FileFingerprint, LocalCoreError> {
    check_regular_executable(path)?;
    let meta = fs::symlink_metadata(path).map_err(|err| {
        binding_invalid(format!(
            "cannot stat bundle binary {}: {err}",
            path.display()
        ))
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let ctime_ns =
            i128::from(meta.ctime()).saturating_mul(1_000_000_000) + i128::from(meta.ctime_nsec());
        Ok(FileFingerprint {
            dev: meta.dev(),
            ino: meta.ino(),
            ctime_ns,
        })
    }
    #[cfg(not(unix))]
    {
        let modified_ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| i128::try_from(d.as_nanos()).unwrap_or(i128::MAX))
            .unwrap_or(0);
        Ok(FileFingerprint {
            dev: 0,
            ino: meta.len(),
            ctime_ns: modified_ns,
        })
    }
}

/// Computes the combined `(dev, ino, ctime_ns)` fingerprint for `executable`,
/// `resources/bin/peer-native`, and `resources/bin/peer-credential-helper`.
pub fn compute_bundle_fingerprint(
    identity: &BundleIdentity,
) -> Result<BundleFingerprint, LocalCoreError> {
    let bin_dir = identity.resources.join("bin");
    let native = bin_dir.join(NATIVE_BINARY_IDENTIFIER);
    let helper = bin_dir.join(HELPER_BINARY_IDENTIFIER);
    Ok(BundleFingerprint {
        executable: compute_file_fingerprint(&identity.executable)?,
        native: compute_file_fingerprint(&native)?,
        helper: compute_file_fingerprint(&helper)?,
    })
}

/// Structured fields parsed from `codesign -dv --verbose=4`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedCodesignInfo {
    pub identifier: Option<String>,
    pub team_identifier: Option<String>,
    pub cdhash: Option<String>,
}

/// Returns true if `value` is a valid 40-character hexadecimal macOS CDHash.
pub fn is_valid_cdhash(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Returns true if `value` is a safe Apple Developer Team OU string.
pub fn is_valid_team_ou(value: &str) -> bool {
    !value.is_empty() && value.len() <= 32 && value.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Returns the expected single-slice macOS architecture string for the host target.
pub fn expected_host_arch() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x86_64"
    }
}

/// Parses `Identifier=`, `TeamIdentifier=`, and `CDHash=` lines from
/// `/usr/bin/codesign -dv --verbose=4` combined output.
pub fn parse_codesign_dvv(output: &str) -> ParsedCodesignInfo {
    let mut info = ParsedCodesignInfo::default();
    for raw_line in output.lines() {
        let line = raw_line.trim();
        if let Some(id) = line.strip_prefix("Identifier=") {
            let trimmed = id.trim();
            if !trimmed.is_empty() && info.identifier.is_none() {
                info.identifier = Some(trimmed.to_owned());
            }
        } else if let Some(team) = line.strip_prefix("TeamIdentifier=") {
            let trimmed = team.trim();
            if !trimmed.is_empty() && trimmed != "not set" && info.team_identifier.is_none() {
                info.team_identifier = Some(trimmed.to_owned());
            }
        } else if let Some(cdhash) = line.strip_prefix("CDHash=") {
            let trimmed = cdhash.trim();
            if is_valid_cdhash(trimmed) && info.cdhash.is_none() {
                info.cdhash = Some(trimmed.to_ascii_lowercase());
            }
        }
    }
    info
}

/// Validates parsed `codesign -dvv` metadata against expected Team OU and Identifier,
/// returning the verified 40-hex-character `CDHash` on success.
pub fn validate_codesign_info(
    info: &ParsedCodesignInfo,
    expected_team_ou: &str,
    expected_identifier: &str,
) -> Result<String, LocalCoreError> {
    if !is_valid_team_ou(expected_team_ou) {
        return Err(binding_invalid("invalid expected macOS Team OU"));
    }
    if expected_identifier.trim().is_empty() {
        return Err(binding_invalid("invalid expected code signing identifier"));
    }
    match info.identifier.as_deref() {
        Some(actual) if actual == expected_identifier => {}
        Some(actual) => {
            return Err(binding_invalid(format!(
                "code signing identifier mismatch: expected '{expected_identifier}', got '{actual}'"
            )));
        }
        None => {
            return Err(binding_invalid(format!(
                "missing code signing identifier (expected '{expected_identifier}')"
            )));
        }
    }
    match info.team_identifier.as_deref() {
        Some(actual) if actual == expected_team_ou => {}
        Some(actual) => {
            return Err(binding_invalid(format!(
                "code signing TeamIdentifier mismatch: expected '{expected_team_ou}', got '{actual}'"
            )));
        }
        None => {
            return Err(binding_invalid(format!(
                "missing TeamIdentifier (expected '{expected_team_ou}')"
            )));
        }
    }
    match info.cdhash.as_deref() {
        Some(hash) if is_valid_cdhash(hash) => Ok(hash.to_owned()),
        _ => Err(binding_invalid(
            "missing or malformed CDHash in codesign output",
        )),
    }
}

/// Validates `/usr/bin/lipo -archs` output against `expected_arch`.
pub fn validate_lipo_archs(output: &str, expected_arch: &str) -> Result<(), LocalCoreError> {
    let actual = output.trim();
    if actual != expected_arch {
        return Err(binding_invalid(format!(
            "binary architecture mismatch: expected '{expected_arch}', got '{actual}'"
        )));
    }
    Ok(())
}

/// Validates that `bytes` contains the embedded helper version marker
/// `peer-helper-version:<release>!` matching `sibling.rs` and `signed-bundle.cjs`.
pub fn validate_helper_version_marker(
    bytes: &[u8],
    expected_release: &str,
) -> Result<(), LocalCoreError> {
    if expected_release.trim().is_empty() {
        return Err(binding_invalid("empty bundle release version"));
    }
    let marker = format!("peer-helper-version:{expected_release}!");
    let needle = marker.as_bytes();
    if !bytes.windows(needle.len()).any(|w| w == needle) {
        return Err(binding_invalid(format!(
            "peer-credential-helper missing embedded version marker for '{expected_release}'"
        )));
    }
    Ok(())
}

/// Inspects an executable path and determines whether it lives inside a macOS
/// `*.app/Contents/MacOS/<binary>` layout.
///
/// - Returns `Ok(None)` when outside a `.app/Contents/MacOS/` bundle.
/// - Returns `Err(LocalCoreError::BundleBindingInvalid)` on path traversal (`..`)
///   or relative bundle paths.
pub fn validate_bundle_layout_paths(
    executable: &Path,
) -> Result<Option<BundlePaths>, LocalCoreError> {
    if executable
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(binding_invalid(
            "bundle executable path must not contain parent directory traversal",
        ));
    }

    let Some(macos_dir) = executable.parent() else {
        return Ok(None);
    };
    let Some(contents_dir) = macos_dir.parent() else {
        return Ok(None);
    };
    let Some(app_bundle) = contents_dir.parent() else {
        return Ok(None);
    };

    let is_macos_dir = macos_dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n == "MacOS");
    let is_contents_dir = contents_dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n == "Contents");
    let is_app_bundle = app_bundle
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("app"));

    if !(is_macos_dir && is_contents_dir && is_app_bundle) {
        return Ok(None);
    }

    if !executable.is_absolute() {
        return Err(binding_invalid(
            "macOS bundle executable path must be absolute",
        ));
    }

    let resources = contents_dir.join("Resources");
    let bin = resources.join("bin");
    Ok(Some(BundlePaths {
        app_bundle: app_bundle.to_path_buf(),
        contents: contents_dir.to_path_buf(),
        executable: executable.to_path_buf(),
        resources,
        native: bin.join(NATIVE_BINARY_IDENTIFIER),
        helper: bin.join(HELPER_BINARY_IDENTIFIER),
        info_plist: contents_dir.join("Info.plist"),
    }))
}

/// Validates that `path` is an absolute, canonical, non-symlink regular executable
/// with safe parent directory ownership and permissions (mirrors `sibling.rs::regular`).
pub fn check_regular_executable(path: &Path) -> Result<(), LocalCoreError> {
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(binding_invalid(format!(
            "executable path must be absolute without traversal: {}",
            path.display()
        )));
    }

    let meta = fs::symlink_metadata(path).map_err(|err| {
        binding_invalid(format!(
            "cannot stat bundle binary {}: {err}",
            path.display()
        ))
    })?;
    let Some(parent) = path.parent() else {
        return Err(binding_invalid("bundle binary missing parent directory"));
    };
    let parent_meta = fs::symlink_metadata(parent).map_err(|err| {
        binding_invalid(format!(
            "cannot stat parent directory {}: {err}",
            parent.display()
        ))
    })?;

    if !meta.is_file() || !parent_meta.is_dir() {
        return Err(binding_invalid(format!(
            "bundle binary must be a regular file in a real directory: {}",
            path.display()
        )));
    }

    let canonical = fs::canonicalize(path).map_err(|err| {
        binding_invalid(format!(
            "cannot canonicalize bundle binary {}: {err}",
            path.display()
        ))
    })?;
    if canonical != path {
        return Err(binding_invalid(format!(
            "bundle binary path contains symlinks or aliases: {}",
            path.display()
        )));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.mode() & 0o111 == 0 {
            return Err(binding_invalid(format!(
                "bundle binary is not executable: {}",
                path.display()
            )));
        }
        if meta.uid() != parent_meta.uid() {
            return Err(binding_invalid(format!(
                "bundle binary owner does not match parent directory: {}",
                path.display()
            )));
        }
        if (meta.mode() | parent_meta.mode()) & 0o022 != 0 {
            return Err(binding_invalid(format!(
                "bundle binary or parent directory has insecure group/world write permissions: {}",
                path.display()
            )));
        }
    }

    Ok(())
}

/// Collects, strictly verifies, and fingerprints the macOS P01 bundle for the
/// current process executable, returning a [`VerifiedBundleRecord`] suitable for
/// runtime `.app` relocation/rename detection.
pub fn collect_current_bundle_verified(
    expected_team_ou: &str,
    expected_version: Option<&str>,
) -> Result<Option<VerifiedBundleRecord>, LocalCoreError> {
    #[cfg(target_os = "macos")]
    {
        let current_exe = std::env::current_exe().map_err(|err| {
            binding_invalid(format!("cannot determine current executable path: {err}"))
        })?;
        if validate_bundle_layout_paths(&current_exe)?.is_none() {
            return Ok(None);
        }
        let live_exe = mac::resolve_live_host_executable(&current_exe)?;
        let Some((identity, host_cdhash, helper_cdhash)) =
            mac::verify_bundle_at_executable(&live_exe, expected_team_ou, expected_version)?
        else {
            return Ok(None);
        };
        verify_loaded_process_cdhash(std::process::id(), &host_cdhash)?;
        let fingerprint = compute_bundle_fingerprint(&identity)?;
        Ok(Some(VerifiedBundleRecord {
            identity,
            host_cdhash: Some(host_cdhash),
            helper_cdhash: Some(helper_cdhash),
            fingerprint,
        }))
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = (expected_team_ou, expected_version);
        Ok(None)
    }
}

/// Collects and strictly verifies the macOS P01 [`BundleIdentity`] for the
/// current process executable.
///
/// - Outside a `.app/Contents/MacOS/` bundle (e.g. dev mode, CLI, `cargo test`),
///   safely returns `Ok(None)`.
/// - On non-macOS targets (Linux / Windows), always returns `Ok(None)`.
/// - Inside a macOS `.app/Contents/MacOS/` bundle, any missing sibling,
///   tampered binary, wrong architecture, wrong Team OU, wrong Identifier,
///   or invalid signature fails closed with [`LocalCoreError::BundleBindingInvalid`].
pub fn collect_current_bundle_identity(
    expected_team_ou: &str,
    expected_version: Option<&str>,
) -> Result<Option<BundleIdentity>, LocalCoreError> {
    Ok(
        collect_current_bundle_verified(expected_team_ou, expected_version)?
            .map(|record| record.identity),
    )
}

/// Collects and verifies the P01 [`BundleIdentity`] for an explicit executable path.
///
/// Useful for bundle verification tests and explicit launcher integrations.
pub fn collect_bundle_identity_for_executable(
    executable: &Path,
    expected_team_ou: &str,
    expected_version: Option<&str>,
) -> Result<Option<BundleIdentity>, LocalCoreError> {
    #[cfg(target_os = "macos")]
    {
        let Some((identity, _host_cdhash, _helper_cdhash)) =
            mac::verify_bundle_at_executable(executable, expected_team_ou, expected_version)?
        else {
            return Ok(None);
        };
        Ok(Some(identity))
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = (expected_team_ou, expected_version);
        let _ = validate_bundle_layout_paths(executable)?;
        Ok(None)
    }
}

/// Verifies on macOS that the live process `pid` matches `expected_cdhash` via
/// `/usr/bin/codesign -v -R '=cdhash H"<cdhash>"' <pid>`.
///
/// On non-macOS targets, checks argument well-formedness and returns `Ok(())`.
pub fn verify_loaded_process_cdhash(pid: u32, expected_cdhash: &str) -> Result<(), LocalCoreError> {
    if pid == 0 || !is_valid_cdhash(expected_cdhash) {
        return Err(binding_invalid(
            "invalid pid or CDHash for live process verification",
        ));
    }
    #[cfg(target_os = "macos")]
    {
        let requirement = format!("=cdhash H\"{expected_cdhash}\"");
        let pid_str = pid.to_string();
        mac::run_tool("/usr/bin/codesign", &["-v", "-R", &requirement, &pid_str])?;
    }
    Ok(())
}

/// Authenticate a second complete copy before using the retirement-only channel.
#[cfg(target_os = "macos")]
pub(super) fn other_copy(
    pid: u32,
    bundle: &BundleIdentity,
    team: &str,
    version: &str,
) -> Result<bool, LocalCoreError> {
    let bad = || binding_invalid("BundleIdentityMismatch");
    if pid == 0
        || pid == std::process::id()
        || !is_valid_team_ou(team)
        || !is_valid_cdhash(&bundle.native_cdhash)
    {
        return Err(bad());
    }
    let raw = mac::run_tool(
        "/usr/sbin/lsof",
        &["-nP", "-a", "-p", &pid.to_string(), "-d", "txt", "-Fn"],
    )?;
    let mut paths = raw
        .lines()
        .filter_map(|l| l.strip_prefix('n'))
        .filter(|s| s.starts_with('/') && s.ends_with("/Contents/Resources/bin/peer-native"));
    let native = Path::new(paths.next().ok_or_else(bad)?);
    if paths.next().is_some() || native.canonicalize().map_err(|_| bad())? != native {
        return Err(bad());
    }
    if native == bundle.resources.join("bin/peer-native") {
        return Ok(false);
    }
    let executable = native
        .ancestors()
        .nth(3)
        .ok_or_else(bad)?
        .join("MacOS/Peer Agent");
    let (old, _, _) =
        mac::verify_bundle_at_executable(&executable, team, Some(version))?.ok_or_else(bad)?;
    if old.resources == bundle.resources
        || old.resources.join("bin/peer-native") != native
        || old.native_cdhash != bundle.native_cdhash
    {
        return Err(bad());
    }
    let hash = &bundle.native_cdhash;
    let requirement = format!(
        r#"=anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = "{team}" and identifier "{NATIVE_BINARY_IDENTIFIER}" and cdhash H"{hash}""#
    );
    mac::run_tool(
        "/usr/bin/codesign",
        &["-v", "-R", &requirement, &pid.to_string()],
    )
    .map_err(|_| bad())?;
    Ok(true)
}

/// An older build may *only* receive shutdown. Validate the loaded image
/// against the Developer ID Application certificate, never its replaced path.
#[cfg(target_os = "macos")]
pub(super) fn verify_retiring_image(
    pid: u32,
    team: &str,
    new_hash: &str,
) -> Result<(), LocalCoreError> {
    if pid == 0
        || pid == std::process::id()
        || !is_valid_team_ou(team)
        || !is_valid_cdhash(new_hash)
    {
        return Err(binding_invalid("BundleIdentityMismatch"));
    }
    let requirement = format!(
        r#"=anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = "{team}" and identifier "{NATIVE_BINARY_IDENTIFIER}" and !(cdhash H"{new_hash}")"#
    );
    mac::run_tool(
        "/usr/bin/codesign",
        &["-v", "-R", &requirement, &pid.to_string()],
    )
    .map_err(|_| binding_invalid("BundleIdentityMismatch"))?;
    Ok(())
}

fn binding_invalid(message: impl Into<String>) -> LocalCoreError {
    LocalCoreError::BundleBindingInvalid {
        message: message.into(),
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use std::{
        process::{Command, Output, Stdio},
        time::{Duration, Instant},
    };
    fn checked_output(command: &mut Command) -> std::io::Result<Output> {
        use std::io::{Error, ErrorKind, Read};
        let start = Instant::now();
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        fn drain(stream: impl Read) -> std::io::Result<Vec<u8>> {
            let mut bytes = Vec::new();
            stream.take(1_048_577).read_to_end(&mut bytes)?;
            if bytes.len() > 1_048_576 {
                return Err(ErrorKind::InvalidData.into());
            }
            Ok(bytes)
        }
        std::thread::scope(|scope| {
            let stdout = child.stdout.take().ok_or(ErrorKind::BrokenPipe)?;
            let stderr = child.stderr.take().ok_or(ErrorKind::BrokenPipe)?;
            let stdout = scope.spawn(move || drain(stdout));
            let stderr = scope.spawn(move || drain(stderr));
            let status = loop {
                if let Some(status) = child.try_wait()? {
                    break status;
                }
                if start.elapsed() > Duration::from_secs(3) {
                    let _ = child.kill();
                    child.wait()?;
                    return Err(ErrorKind::TimedOut.into());
                }
                std::thread::sleep(Duration::from_millis(5));
            };
            Ok(Output {
                status,
                stdout: stdout
                    .join()
                    .map_err(|_| Error::other("verifier stdout"))??,
                stderr: stderr
                    .join()
                    .map_err(|_| Error::other("verifier stderr"))??,
            })
        })
    }

    pub(super) fn run_tool(tool: &str, args: &[&str]) -> Result<String, LocalCoreError> {
        let output = checked_output(Command::new(tool).args(args))
            .map_err(|err| binding_invalid(format!("failed to execute {tool}: {err}")))?;
        if !output.status.success() {
            let detail = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            return Err(binding_invalid(format!(
                "{tool} rejected bundle verification (status {}): {detail}",
                output
                    .status
                    .code()
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "signal".to_owned())
            )));
        }
        let mut combined = output.stdout;
        combined.extend_from_slice(&output.stderr);
        Ok(String::from_utf8_lossy(&combined).into_owned())
    }

    pub(super) fn run_tool_on_path(
        tool: &str,
        args: &[&str],
        path: &Path,
    ) -> Result<String, LocalCoreError> {
        let output = checked_output(Command::new(tool).args(args).arg(path))
            .map_err(|err| binding_invalid(format!("failed to execute {tool}: {err}")))?;
        if !output.status.success() {
            let detail = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            return Err(binding_invalid(format!(
                "{tool} verification failed for {}: {detail}",
                path.display()
            )));
        }
        let mut combined = output.stdout;
        combined.extend_from_slice(&output.stderr);
        Ok(String::from_utf8_lossy(&combined).into_owned())
    }

    pub(super) fn resolve_live_host_executable(
        fallback_exe: &Path,
    ) -> Result<PathBuf, LocalCoreError> {
        let pid_str = std::process::id().to_string();
        if let Ok(output) = run_tool(
            "/usr/sbin/lsof",
            &["-a", "-p", &pid_str, "-d", "txt", "-Fn"],
        ) {
            let suffix = fallback_exe
                .file_name()
                .and_then(|n| n.to_str())
                .map(|name| format!("/Contents/MacOS/{name}"));
            if let Some(suffix) = suffix {
                let mut matches = output
                    .lines()
                    .filter_map(|line| line.strip_prefix('n'))
                    .filter(|p| p.starts_with('/') && p.ends_with(&suffix))
                    .map(PathBuf::from);
                if let Some(first) = matches.next() {
                    if matches.next().is_some() {
                        return Err(binding_invalid(
                            "ambiguous live executable image in lsof output",
                        ));
                    }
                    return fs::canonicalize(&first).map_err(|err| {
                        binding_invalid(format!(
                            "cannot canonicalize live host executable {}: {err}",
                            first.display()
                        ))
                    });
                }
            }
        }
        fs::canonicalize(fallback_exe).map_err(|err| {
            binding_invalid(format!(
                "cannot canonicalize host executable {}: {err}",
                fallback_exe.display()
            ))
        })
    }

    fn inspect_signed_binary(
        path: &Path,
        expected_team_ou: &str,
        expected_identifier: &str,
    ) -> Result<String, LocalCoreError> {
        check_regular_executable(path)?;
        let arch_out = run_tool_on_path("/usr/bin/lipo", &["-archs"], path)?;
        validate_lipo_archs(&arch_out, expected_host_arch())?;
        let dvv_out = run_tool_on_path("/usr/bin/codesign", &["-dv", "--verbose=4"], path)?;
        let parsed = parse_codesign_dvv(&dvv_out);
        let cdhash = validate_codesign_info(&parsed, expected_team_ou, expected_identifier)?;
        let requirement = format!(
            "=anchor apple generic and certificate leaf[subject.OU] = \"{expected_team_ou}\" and identifier \"{expected_identifier}\" and cdhash H\"{cdhash}\""
        );
        run_tool_on_path(
            "/usr/bin/codesign",
            &["--verify", "--strict", "-R", &requirement],
            path,
        )?;
        Ok(cdhash)
    }

    pub(super) fn verify_bundle_at_executable(
        executable: &Path,
        expected_team_ou: &str,
        expected_version: Option<&str>,
    ) -> Result<Option<(BundleIdentity, String, String)>, LocalCoreError> {
        let Some(paths) = validate_bundle_layout_paths(executable)? else {
            return Ok(None);
        };
        if !is_valid_team_ou(expected_team_ou) {
            return Err(binding_invalid("invalid expected macOS Team OU"));
        }

        // Verify regular non-symlink executable preconditions before invoking OS tools.
        check_regular_executable(&paths.executable)?;
        check_regular_executable(&paths.native)?;
        check_regular_executable(&paths.helper)?;

        // Verify the enclosing .app bundle signature.
        run_tool_on_path(
            "/usr/bin/codesign",
            &["--verify", "--strict"],
            &paths.app_bundle,
        )?;

        // Verify Info.plist CFBundleShortVersionString.
        let release = run_tool_on_path(
            "/usr/libexec/PlistBuddy",
            &["-c", "Print :CFBundleShortVersionString"],
            &paths.info_plist,
        )?;
        let release = release.trim();
        if release.is_empty() {
            return Err(binding_invalid(
                "missing CFBundleShortVersionString in bundle Info.plist",
            ));
        }
        if let Some(expected) = expected_version
            && release != expected
        {
            return Err(binding_invalid(format!(
                "bundle Info.plist version mismatch: expected '{expected}', got '{release}'"
            )));
        }

        let (host_cdhash, native_cdhash, helper_cdhash) = std::thread::scope(|s| {
            let host = s.spawn(|| {
                inspect_signed_binary(&paths.executable, expected_team_ou, HOST_BUNDLE_IDENTIFIER)
            });
            let native = s.spawn(|| {
                inspect_signed_binary(&paths.native, expected_team_ou, NATIVE_BINARY_IDENTIFIER)
            });
            let helper =
                inspect_signed_binary(&paths.helper, expected_team_ou, HELPER_BINARY_IDENTIFIER)?;
            Ok::<_, LocalCoreError>((
                host.join()
                    .map_err(|_| binding_invalid("host check failed"))??,
                native
                    .join()
                    .map_err(|_| binding_invalid("native check failed"))??,
                helper,
            ))
        })?;
        let helper_bytes = fs::read(&paths.helper).map_err(|err| {
            binding_invalid(format!(
                "failed to read peer-credential-helper for version verification: {err}"
            ))
        })?;
        validate_helper_version_marker(&helper_bytes, release)?;

        Ok(Some((
            BundleIdentity {
                executable: paths.executable,
                resources: paths.resources,
                native_cdhash,
            },
            host_cdhash,
            helper_cdhash,
        )))
    }
}

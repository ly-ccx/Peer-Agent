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
pub const HOST_BUNDLE_IDENTIFIER: &str = peer_runtime::credentials::DESKTOP_BUNDLE_ID;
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
/// Apple public `Security.framework` (`SecCode::copy_guest_with_attribues`),
/// with explicit diagnostic CLI mode gated by `PEER_MACOS_VERIFY_BACKEND=codesign-cli`.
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
        if mac::use_cli_diagnostic_backend() {
            let pid_str = pid.to_string();
            mac::run_tool("/usr/bin/codesign", &["-v", "-R", &requirement, &pid_str])?;
        } else {
            mac::verify_process_requirement(pid, &requirement)?;
        }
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
    let native_path = mac::resolve_process_executable_path(pid).map_err(|_| bad())?;
    let native = native_path.as_path();
    let native_str = native.to_str().ok_or_else(bad)?;
    if !native_str.starts_with('/') || !native_str.ends_with("/Contents/Resources/bin/peer-native")
    {
        return Err(bad());
    }
    if native.canonicalize().map_err(|_| bad())? != native {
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
    if mac::use_cli_diagnostic_backend() {
        mac::run_tool(
            "/usr/bin/codesign",
            &["-v", "-R", &requirement, &pid.to_string()],
        )
        .map_err(|_| bad())?;
    } else {
        mac::verify_process_requirement(pid, &requirement).map_err(|_| bad())?;
    }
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
    if mac::use_cli_diagnostic_backend() {
        mac::run_tool(
            "/usr/bin/codesign",
            &["-v", "-R", &requirement, &pid.to_string()],
        )
        .map_err(|_| binding_invalid("BundleIdentityMismatch"))?;
    } else {
        mac::verify_process(pid, &requirement, true)
            .map_err(|_| binding_invalid("BundleIdentityMismatch"))?;
    }
    Ok(())
}

/// Structured diagnostic category for `BundleBindingInvalid` (never alters user-facing copy).
pub(super) fn classify_binding_invalid(message: &str) -> &'static str {
    let lower = message.to_ascii_lowercase();
    if lower.contains("insecure group/world write")
        || lower.contains("owner does not match")
        || lower.contains("unsafe daemon artifacts")
        || lower.contains("0775")
    {
        "bad_permissions_0775"
    } else if lower.contains("symlink")
        || lower.contains("aliases")
        || lower.contains("regular file")
        || lower.contains("traversal")
    {
        "symlink_rejected"
    } else if lower.contains("did not complete") || lower.contains("timed out") {
        "verification_timeout"
    } else if lower.contains("teamidentifier")
        || lower.contains("identifier mismatch")
        || lower.contains("missing code signing identifier")
        || lower.contains("missing teamidentifier")
    {
        "wrong_team_or_id"
    } else if lower.contains("could not locate live process")
        || lower.contains("guest_code_unavailable")
    {
        "guest_code_unavailable"
    } else if lower.contains("does not match descriptor pid")
        || lower.contains("does not own endpoint")
        || lower.contains("boundcdhash")
    {
        "pid_or_endpoint_mismatch"
    } else if lower.contains("rejected")
        || lower.contains("cdhash")
        || lower.contains("superblob")
        || lower.contains("codedirectory")
        || lower.contains("not code signed")
        || lower.contains("version marker")
        || lower.contains("version mismatch")
        || lower.contains("mach-o")
        || lower.contains("architecture mismatch")
        || lower.contains("signature")
    {
        "tampered_binary"
    } else {
        "bundle_binding_invalid"
    }
}

pub(super) fn log_binding_invalid(message: &str) {
    let category = classify_binding_invalid(message);
    eprintln!("BINDING_INVALID category={category} detail={message}");
}

fn binding_invalid(message: impl Into<String>) -> LocalCoreError {
    let message = message.into();
    log_binding_invalid(&message);
    LocalCoreError::BundleBindingInvalid { message }
}

/// Parses architecture names from a Mach-O or universal (Fat) binary header.
/// Equivalent to `/usr/bin/lipo -archs` without spawning a subprocess.
pub fn parse_macho_archs_bytes(bytes: &[u8]) -> Result<String, LocalCoreError> {
    fn read_u32_be(buf: &[u8], off: usize) -> Option<u32> {
        Some(u32::from_be_bytes(buf.get(off..off + 4)?.try_into().ok()?))
    }
    fn read_u32_le(buf: &[u8], off: usize) -> Option<u32> {
        Some(u32::from_le_bytes(buf.get(off..off + 4)?.try_into().ok()?))
    }
    fn cpu_name(cpu_type: u32) -> Result<&'static str, LocalCoreError> {
        match cpu_type {
            0x0100_000c => Ok("arm64"),
            0x0100_0007 => Ok("x86_64"),
            7 => Ok("i386"),
            12 => Ok("arm"),
            other => Err(binding_invalid(format!(
                "unsupported Mach-O CPU type: 0x{other:08x}"
            ))),
        }
    }
    let magic_be = read_u32_be(bytes, 0)
        .ok_or_else(|| binding_invalid("Mach-O header truncated (< 4 bytes)"))?;
    match magic_be {
        // MH_MAGIC_64 / MH_MAGIC (big-endian)
        0xfeed_facf | 0xfeed_face => {
            let cpu = read_u32_be(bytes, 4)
                .ok_or_else(|| binding_invalid("Mach-O header truncated (cputype)"))?;
            Ok(cpu_name(cpu)?.to_owned())
        }
        // MH_CIGAM_64 / MH_CIGAM (little-endian)
        0xcffa_edfe | 0xcefa_edfe => {
            let cpu = read_u32_le(bytes, 4)
                .ok_or_else(|| binding_invalid("Mach-O header truncated (cputype)"))?;
            Ok(cpu_name(cpu)?.to_owned())
        }
        // FAT_MAGIC (big-endian) / FAT_CIGAM (little-endian)
        0xcafe_babe | 0xbeba_feca => {
            let be = magic_be == 0xcafe_babe;
            let read_u32 = if be { read_u32_be } else { read_u32_le };
            let nfat = read_u32(bytes, 4)
                .ok_or_else(|| binding_invalid("Fat Mach-O header truncated (nfat_arch)"))?;
            if nfat == 0 || nfat > 16 {
                return Err(binding_invalid(format!(
                    "invalid Fat Mach-O slice count: {nfat}"
                )));
            }
            let mut archs = Vec::with_capacity(nfat as usize);
            for idx in 0..nfat as usize {
                let cpu = read_u32(bytes, 8 + idx * 20)
                    .ok_or_else(|| binding_invalid("Fat Mach-O arch entry truncated"))?;
                archs.push(cpu_name(cpu)?);
            }
            Ok(archs.join(" "))
        }
        // FAT_MAGIC_64 (big-endian) / FAT_CIGAM_64 (little-endian)
        0xcafe_babf | 0xbfba_feca => {
            let be = magic_be == 0xcafe_babf;
            let read_u32 = if be { read_u32_be } else { read_u32_le };
            let nfat = read_u32(bytes, 4)
                .ok_or_else(|| binding_invalid("Fat64 Mach-O header truncated (nfat_arch)"))?;
            if nfat == 0 || nfat > 16 {
                return Err(binding_invalid(format!(
                    "invalid Fat64 Mach-O slice count: {nfat}"
                )));
            }
            let mut archs = Vec::with_capacity(nfat as usize);
            for idx in 0..nfat as usize {
                let cpu = read_u32(bytes, 8 + idx * 32)
                    .ok_or_else(|| binding_invalid("Fat64 Mach-O arch entry truncated"))?;
                archs.push(cpu_name(cpu)?);
            }
            Ok(archs.join(" "))
        }
        other => Err(binding_invalid(format!(
            "unrecognized Mach-O magic: 0x{other:08x}"
        ))),
    }
}

/// Extracts top-level `CFBundleShortVersionString` from an XML `Info.plist`.
/// Rejects malformed XML and ignores identically named keys inside nested dicts/arrays.
pub fn parse_plist_short_version_xml(xml: &str) -> Result<String, LocalCoreError> {
    fn decode_xml_entities(input: &str) -> Result<String, LocalCoreError> {
        let mut out = String::with_capacity(input.len());
        let mut rest = input;
        while let Some(amp) = rest.find('&') {
            out.push_str(&rest[..amp]);
            let after = &rest[amp + 1..];
            let Some(semi) = after.find(';') else {
                return Err(binding_invalid("malformed XML entity in Info.plist"));
            };
            let entity = &after[..semi];
            match entity {
                "amp" => out.push('&'),
                "lt" => out.push('<'),
                "gt" => out.push('>'),
                "quot" => out.push('"'),
                "apos" => out.push('\''),
                _ if entity.starts_with('#') => {
                    let code = if let Some(hex) = entity.strip_prefix("#x") {
                        u32::from_str_radix(hex, 16).ok()
                    } else {
                        entity[1..].parse::<u32>().ok()
                    }
                    .and_then(char::from_u32)
                    .ok_or_else(|| binding_invalid("invalid numeric XML entity in Info.plist"))?;
                    out.push(code);
                }
                _ => {
                    return Err(binding_invalid(format!(
                        "unsupported XML entity '&{entity};' in Info.plist"
                    )));
                }
            }
            rest = &after[semi + 1..];
        }
        out.push_str(rest);
        Ok(out)
    }

    let bytes = xml.as_bytes();
    let mut pos = 0usize;
    let mut depth = 0usize;
    let mut expect_version_value = false;
    let mut found: Option<String> = None;

    while let Some(rel_lt) = xml[pos..].find('<') {
        let lt = pos + rel_lt;
        if xml[lt..].starts_with("<!--") {
            let end = xml[lt + 4..]
                .find("-->")
                .ok_or_else(|| binding_invalid("unterminated XML comment in Info.plist"))?;
            pos = lt + 4 + end + 3;
            continue;
        }
        if xml[lt..].starts_with("<?") {
            let end = xml[lt + 2..]
                .find("?>")
                .ok_or_else(|| binding_invalid("unterminated XML PI in Info.plist"))?;
            pos = lt + 2 + end + 2;
            continue;
        }
        if xml[lt..].starts_with("<!") {
            let end = xml[lt + 2..]
                .find('>')
                .ok_or_else(|| binding_invalid("unterminated XML doctype in Info.plist"))?;
            pos = lt + 2 + end + 1;
            continue;
        }
        let gt_rel = xml[lt + 1..]
            .find('>')
            .ok_or_else(|| binding_invalid("unterminated XML tag in Info.plist"))?;
        let gt = lt + 1 + gt_rel;
        let raw_tag = xml[lt + 1..gt].trim();
        pos = gt + 1;
        if raw_tag.is_empty() {
            return Err(binding_invalid("empty XML tag in Info.plist"));
        }
        let self_closing = raw_tag.ends_with('/');
        let closing = raw_tag.starts_with('/');
        let name = raw_tag
            .trim_start_matches('/')
            .trim_end_matches('/')
            .split_ascii_whitespace()
            .next()
            .unwrap_or("");

        if closing {
            if matches!(name, "dict" | "array") {
                depth = depth.saturating_sub(1);
            }
            continue;
        }
        if matches!(name, "dict" | "array") {
            if expect_version_value && depth == 1 {
                return Err(binding_invalid(
                    "CFBundleShortVersionString in Info.plist must be a string",
                ));
            }
            if !self_closing {
                depth += 1;
            }
            continue;
        }
        if depth != 1 {
            continue;
        }
        if name == "key" && !self_closing {
            let close = xml[pos..]
                .find("</key>")
                .ok_or_else(|| binding_invalid("unterminated <key> in Info.plist"))?;
            let key_text = decode_xml_entities(xml[pos..pos + close].trim())?;
            expect_version_value = key_text == "CFBundleShortVersionString";
            pos += close + "</key>".len();
            continue;
        }
        if expect_version_value {
            if name != "string" || self_closing {
                return Err(binding_invalid(
                    "CFBundleShortVersionString in Info.plist must be a non-empty string",
                ));
            }
            let close = xml[pos..]
                .find("</string>")
                .ok_or_else(|| binding_invalid("unterminated <string> in Info.plist"))?;
            let value = decode_xml_entities(xml[pos..pos + close].trim())?;
            let trimmed = value.trim();
            if trimmed.is_empty() {
                return Err(binding_invalid(
                    "empty CFBundleShortVersionString in Info.plist",
                ));
            }
            if found.is_some() {
                return Err(binding_invalid(
                    "duplicate CFBundleShortVersionString in Info.plist",
                ));
            }
            found = Some(trimmed.to_owned());
            expect_version_value = false;
            pos += close + "</string>".len();
        }
        if pos >= bytes.len() {
            break;
        }
    }

    found.ok_or_else(|| binding_invalid("missing CFBundleShortVersionString in bundle Info.plist"))
}

/// Extracts `(identifier, cdhash_hex)` from the `LC_CODE_SIGNATURE` SuperBlob
/// of a thin little-endian 64-bit Mach-O binary without reading the whole file.
#[cfg(target_os = "macos")]
fn extract_macho_code_signature_info(path: &Path) -> Result<(String, String), LocalCoreError> {
    use sha2::{Digest, Sha256, Sha384};
    use std::io::{Read, Seek, SeekFrom};

    fn read_u32_le(buf: &[u8], off: usize) -> Option<u32> {
        Some(u32::from_le_bytes(buf.get(off..off + 4)?.try_into().ok()?))
    }
    fn read_u32_be(buf: &[u8], off: usize) -> Option<u32> {
        Some(u32::from_be_bytes(buf.get(off..off + 4)?.try_into().ok()?))
    }
    fn to_hex20(bytes: &[u8]) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(40);
        for &b in &bytes[..20] {
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
        out
    }

    let mut file = fs::File::open(path).map_err(|err| {
        binding_invalid(format!(
            "cannot open bundle binary {}: {err}",
            path.display()
        ))
    })?;
    let file_len = file
        .metadata()
        .map_err(|err| {
            binding_invalid(format!(
                "cannot stat bundle binary {}: {err}",
                path.display()
            ))
        })?
        .len();
    let mut header = [0u8; 32];
    file.read_exact(&mut header).map_err(|err| {
        binding_invalid(format!(
            "cannot read Mach-O header {}: {err}",
            path.display()
        ))
    })?;
    let magic = read_u32_le(&header, 0).unwrap_or(0);
    if magic != 0xfeed_facf {
        return Err(binding_invalid(format!(
            "expected thin 64-bit Mach-O binary at {} (magic=0x{magic:08x})",
            path.display()
        )));
    }
    let ncmds = read_u32_le(&header, 16).unwrap_or(0) as usize;
    let sizeofcmds = read_u32_le(&header, 20).unwrap_or(0) as usize;
    if ncmds == 0 || sizeofcmds == 0 || sizeofcmds > 16 * 1024 * 1024 {
        return Err(binding_invalid("invalid Mach-O load commands table"));
    }
    let mut cmds = vec![0u8; sizeofcmds];
    file.read_exact(&mut cmds).map_err(|err| {
        binding_invalid(format!(
            "cannot read Mach-O load commands {}: {err}",
            path.display()
        ))
    })?;
    let mut off = 0usize;
    let mut sig_loc: Option<(u64, usize)> = None;
    for _ in 0..ncmds {
        let cmd = read_u32_le(&cmds, off)
            .ok_or_else(|| binding_invalid("truncated Mach-O load command"))?;
        let cmdsize = read_u32_le(&cmds, off + 4)
            .ok_or_else(|| binding_invalid("truncated Mach-O load command size"))?
            as usize;
        if cmdsize < 8 || off.saturating_add(cmdsize) > cmds.len() {
            return Err(binding_invalid("corrupt Mach-O load command bounds"));
        }
        if cmd == 0x1d && cmdsize >= 16 {
            let dataoff = read_u32_le(&cmds, off + 8).unwrap_or(0) as u64;
            let datasize = read_u32_le(&cmds, off + 12).unwrap_or(0) as usize;
            sig_loc = Some((dataoff, datasize));
            break;
        }
        off += cmdsize;
    }
    let (dataoff, datasize) = sig_loc
        .ok_or_else(|| binding_invalid(format!("binary is not code signed: {}", path.display())))?;
    if !(12..=16 * 1024 * 1024).contains(&datasize)
        || dataoff.saturating_add(datasize as u64) > file_len
    {
        return Err(binding_invalid("invalid LC_CODE_SIGNATURE bounds"));
    }
    file.seek(SeekFrom::Start(dataoff))
        .map_err(|err| binding_invalid(format!("cannot seek to code signature: {err}")))?;
    let mut super_blob = vec![0u8; datasize];
    file.read_exact(&mut super_blob)
        .map_err(|err| binding_invalid(format!("cannot read code signature blob: {err}")))?;
    let sb_magic = read_u32_be(&super_blob, 0).unwrap_or(0);
    let sb_len = read_u32_be(&super_blob, 4).unwrap_or(0) as usize;
    let sb_count = read_u32_be(&super_blob, 8).unwrap_or(0) as usize;
    if sb_magic != 0xfade_0cc0
        || sb_len < 12
        || sb_len > super_blob.len()
        || sb_count == 0
        || sb_count > 64
        || 12 + sb_count * 8 > sb_len
    {
        return Err(binding_invalid("invalid code signature SuperBlob"));
    }

    // Rank CodeDirectory hash types: SHA-256 (2/3) > SHA-384 (4).
    let mut best: Option<(u8, String, String)> = None;
    for i in 0..sb_count {
        let entry = 12 + i * 8;
        let slot_type = read_u32_be(&super_blob, entry).unwrap_or(u32::MAX);
        if slot_type != 0 && !(0x1000..0x1005).contains(&slot_type) {
            continue;
        }
        let cd_off = read_u32_be(&super_blob, entry + 4).unwrap_or(0) as usize;
        if cd_off.saturating_add(44) > sb_len {
            continue;
        }
        let cd_magic = read_u32_be(&super_blob, cd_off).unwrap_or(0);
        let cd_len = read_u32_be(&super_blob, cd_off + 4).unwrap_or(0) as usize;
        if cd_magic != 0xfade_0c02 || cd_len < 44 || cd_off.saturating_add(cd_len) > sb_len {
            continue;
        }
        let cd_bytes = &super_blob[cd_off..cd_off + cd_len];
        let ident_off = read_u32_be(cd_bytes, 20).unwrap_or(0) as usize;
        if ident_off >= cd_bytes.len() {
            return Err(binding_invalid("CodeDirectory identOffset out of bounds"));
        }
        let ident_slice = &cd_bytes[ident_off..];
        let nul = ident_slice
            .iter()
            .position(|&b| b == 0)
            .ok_or_else(|| binding_invalid("unterminated identifier in CodeDirectory"))?;
        let identifier = std::str::from_utf8(&ident_slice[..nul])
            .map_err(|_| binding_invalid("non-UTF-8 identifier in CodeDirectory"))?
            .to_owned();
        let hash_type = cd_bytes[37];
        let (rank, cdhash) = match hash_type {
            2 | 3 => {
                let digest = Sha256::digest(cd_bytes);
                (3u8, to_hex20(&digest))
            }
            4 => {
                let digest = Sha384::digest(cd_bytes);
                (2u8, to_hex20(&digest))
            }
            _ => continue,
        };
        if best.as_ref().is_none_or(|(r, _, _)| rank > *r) {
            best = Some((rank, identifier, cdhash));
        }
    }

    best.map(|(_, id, hash)| (id, hash))
        .ok_or_else(|| binding_invalid("missing SHA-256/SHA-384 CodeDirectory in signature"))
}

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use core_foundation::url::CFURL;
    use security_framework::os::macos::code_signing::{
        Flags, GuestAttributes, SecCode, SecRequirement, SecStaticCode,
    };
    use std::{
        process::{Command, Output, Stdio},
        time::{Duration, Instant},
    };

    /// Explicit diagnostic/comparison switch (`PEER_MACOS_VERIFY_BACKEND=codesign-cli`).
    /// Never used as an automatic fallback when native verification rejects a bundle.
    pub(super) fn use_cli_diagnostic_backend() -> bool {
        std::env::var("PEER_MACOS_VERIFY_BACKEND")
            .ok()
            .is_some_and(|v| v.trim() == "codesign-cli")
    }

    pub(super) fn resolve_process_executable_path(pid: u32) -> Result<PathBuf, LocalCoreError> {
        let pid_i32 =
            i32::try_from(pid).map_err(|_| binding_invalid("process pid out of range"))?;
        let path = libproc::libproc::proc_pid::pidpath(pid_i32).map_err(|err| {
            binding_invalid(format!("libproc pidpath failed for pid {pid}: {err}"))
        })?;
        Ok(PathBuf::from(path))
    }

    /// Apple `CSCommon.h` transient guest-code lookup statuses while a freshly
    /// spawned process is settling in `execve`/`dyld`. Validity/signature/team/id
    /// failures are NEVER classified as transient and fail closed immediately.
    pub(super) fn is_transient_guest_lookup_status(status: i32) -> bool {
        matches!(
            status,
            -67065 // errSecCSNoSuchCode
                | -67046 // errSecCSNotAHost
                | -67048 // errSecCSInternalError
        )
    }

    pub(super) fn verify_process_requirement(
        pid: u32,
        requirement_str: &str,
    ) -> Result<(), LocalCoreError> {
        verify_process(pid, requirement_str, false)
    }

    pub(super) fn verify_process(
        pid: u32,
        requirement_str: &str,
        retiring: bool,
    ) -> Result<(), LocalCoreError> {
        use core_foundation::{base::TCFType, boolean::CFBoolean, string::CFString};
        let pid_i32 =
            i32::try_from(pid).map_err(|_| binding_invalid("process pid out of range"))?;
        // `/usr/bin/codesign -R` uses a leading `=` to denote an explicit requirement;
        // `SecRequirementCreateWithString` rejects `=` with `errSecCSReqInvalid (-67052)`.
        let requirement_str = requirement_str.strip_prefix('=').unwrap_or(requirement_str);
        let requirement: SecRequirement = requirement_str
            .parse()
            .map_err(|err| binding_invalid(format!("invalid Security requirement: {err}")))?;
        let mut attrs = GuestAttributes::new();
        attrs.set_pid(pid_i32);
        // kSecGuestAttributeDynamicCode (SecCode.h). A replaced pathname
        // describes the successor, so ordinary static guest lookup returns
        // errSecCSStaticCodeChanged. Authenticate the kernel's running image
        // only for the shutdown channel. Keep the full Developer ID requirement.
        let dynamic = CFString::new("dynamicCode");
        if retiring {
            attrs.set_other(
                dynamic.as_concrete_TypeRef(),
                CFBoolean::true_value().as_CFTypeRef(),
            );
        }
        let backoffs_ms = [15u64, 30, 60, 120, 240];
        let mut attempt = 0usize;
        let code = loop {
            match SecCode::copy_guest_with_attribues(None, &attrs, Flags::NONE) {
                Ok(code) => break code,
                Err(err)
                    if is_transient_guest_lookup_status(err.code())
                        && attempt < backoffs_ms.len() =>
                {
                    let delay = Duration::from_millis(backoffs_ms[attempt]);
                    attempt += 1;
                    std::thread::sleep(delay);
                }
                Err(err) => {
                    return Err(binding_invalid(format!(
                        "Security.framework could not locate live process {pid} (status={}, attempts={}): {err}",
                        err.code(),
                        attempt + 1
                    )));
                }
            }
        };
        code.check_validity(Flags::NONE, &requirement)
            .map_err(|err| {
                binding_invalid(format!(
                    "Security.framework rejected live process {pid} (status={}): {err}",
                    err.code()
                ))
            })
    }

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
        let mut command = Command::new(tool);
        if tool == "/usr/sbin/lsof" {
            // Keep the opt-in CLI comparison backend independent of Finder's locale.
            command.env("LC_ALL", "en_US.UTF-8");
        }
        let output = checked_output(command.args(args))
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
        if !use_cli_diagnostic_backend()
            && let Ok(live) = resolve_process_executable_path(std::process::id())
        {
            let suffix = fallback_exe
                .file_name()
                .and_then(|n| n.to_str())
                .map(|name| format!("/Contents/MacOS/{name}"));
            if let Some(suffix) = suffix
                && live
                    .to_str()
                    .is_some_and(|s| s.starts_with('/') && s.ends_with(&suffix))
            {
                return fs::canonicalize(&live).map_err(|err| {
                    binding_invalid(format!(
                        "cannot canonicalize live host executable {}: {err}",
                        live.display()
                    ))
                });
            }
        }
        if use_cli_diagnostic_backend() {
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
        }
        fs::canonicalize(fallback_exe).map_err(|err| {
            binding_invalid(format!(
                "cannot canonicalize host executable {}: {err}",
                fallback_exe.display()
            ))
        })
    }

    fn read_macho_archs_in_process(path: &Path) -> Result<String, LocalCoreError> {
        use std::io::Read;
        let file = fs::File::open(path).map_err(|err| {
            binding_invalid(format!(
                "cannot open bundle binary {}: {err}",
                path.display()
            ))
        })?;
        let mut head = Vec::with_capacity(512);
        file.take(512).read_to_end(&mut head).map_err(|err| {
            binding_invalid(format!(
                "cannot read Mach-O header {}: {err}",
                path.display()
            ))
        })?;
        parse_macho_archs_bytes(&head)
    }

    fn read_info_plist_version(info_plist: &Path) -> Result<String, LocalCoreError> {
        use std::io::Read;
        let meta = fs::symlink_metadata(info_plist).map_err(|err| {
            binding_invalid(format!(
                "cannot stat bundle Info.plist {}: {err}",
                info_plist.display()
            ))
        })?;
        if !meta.is_file() {
            return Err(binding_invalid("bundle Info.plist must be a regular file"));
        }
        let mut bytes = Vec::with_capacity(meta.len().min(65_536) as usize);
        fs::File::open(info_plist)
            .map_err(|err| binding_invalid(format!("cannot open bundle Info.plist: {err}")))?
            .take(1_048_577)
            .read_to_end(&mut bytes)
            .map_err(|err| binding_invalid(format!("cannot read bundle Info.plist: {err}")))?;
        if bytes.len() > 1_048_576 {
            return Err(binding_invalid("bundle Info.plist exceeds 1 MiB limit"));
        }
        if bytes.starts_with(b"bplist00") {
            return run_tool_on_path(
                "/usr/libexec/PlistBuddy",
                &["-c", "Print :CFBundleShortVersionString"],
                info_plist,
            )
            .map(|s| s.trim().to_owned());
        }
        let xml = std::str::from_utf8(&bytes)
            .map_err(|_| binding_invalid("bundle Info.plist is not valid UTF-8"))?;
        parse_plist_short_version_xml(xml)
    }

    fn inspect_signed_binary_native(
        code_path: &Path,
        binary_path: &Path,
        is_bundle: bool,
        expected_team_ou: &str,
        expected_identifier: &str,
    ) -> Result<String, LocalCoreError> {
        let arch_out = read_macho_archs_in_process(binary_path)?;
        validate_lipo_archs(&arch_out, expected_host_arch())?;
        let (identifier, cdhash) = extract_macho_code_signature_info(binary_path)?;
        if identifier != expected_identifier {
            return Err(binding_invalid(format!(
                "code signing identifier mismatch: expected '{expected_identifier}', got '{identifier}'"
            )));
        }
        if !is_valid_cdhash(&cdhash) {
            return Err(binding_invalid(
                "missing or malformed CDHash in CodeDirectory",
            ));
        }
        let requirement_str = format!(
            "anchor apple generic and certificate leaf[subject.OU] = \"{expected_team_ou}\" and identifier \"{expected_identifier}\" and cdhash H\"{cdhash}\""
        );
        let requirement: SecRequirement = requirement_str
            .parse()
            .map_err(|err| binding_invalid(format!("invalid Security requirement: {err}")))?;
        let url = CFURL::from_path(code_path, is_bundle).ok_or_else(|| {
            binding_invalid(format!(
                "cannot construct CFURL for {}",
                code_path.display()
            ))
        })?;
        let static_code = SecStaticCode::from_path(&url, Flags::NONE).map_err(|err| {
            binding_invalid(format!(
                "Security.framework could not open {}: {err}",
                code_path.display()
            ))
        })?;
        // Single-pass strict validation checking TeamOU, Identifier, CDHash,
        // Apple generic anchor, and (for the `.app` target) bundle resources.
        static_code
            .check_validity(Flags::STRICT_VALIDATE, &requirement)
            .map_err(|err| {
                binding_invalid(format!(
                    "Security.framework rejected {}: {err}",
                    code_path.display()
                ))
            })?;
        Ok(cdhash)
    }

    fn inspect_signed_binary_cli(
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

        // Verify regular non-symlink executable preconditions before inspecting binaries.
        check_regular_executable(&paths.executable)?;
        check_regular_executable(&paths.native)?;
        check_regular_executable(&paths.helper)?;

        let cli_mode = use_cli_diagnostic_backend();
        if cli_mode {
            run_tool_on_path(
                "/usr/bin/codesign",
                &["--verify", "--strict"],
                &paths.app_bundle,
            )?;
        }

        // Verify Info.plist CFBundleShortVersionString in-process.
        let release = if cli_mode {
            run_tool_on_path(
                "/usr/libexec/PlistBuddy",
                &["-c", "Print :CFBundleShortVersionString"],
                &paths.info_plist,
            )?
            .trim()
            .to_owned()
        } else {
            read_info_plist_version(&paths.info_plist)?
        };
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

        let timing = std::env::var_os("PEER_NSH_START_TIMINGS").is_some();
        let t_p01 = Instant::now();
        let (host_cdhash, native_cdhash, helper_cdhash) = std::thread::scope(|s| {
            let host = s.spawn(|| {
                let t = Instant::now();
                let res = if cli_mode {
                    inspect_signed_binary_cli(
                        &paths.executable,
                        expected_team_ou,
                        HOST_BUNDLE_IDENTIFIER,
                    )
                } else {
                    // Validate the enclosing `.app` bundle, its resources seal,
                    // and main executable in one single Security.framework pass.
                    inspect_signed_binary_native(
                        &paths.app_bundle,
                        &paths.executable,
                        true,
                        expected_team_ou,
                        HOST_BUNDLE_IDENTIFIER,
                    )
                };
                if timing {
                    eprintln!(
                        "START_TIMING p01_host_ms={:.2}",
                        t.elapsed().as_secs_f64() * 1000.0
                    );
                }
                res
            });
            let native = s.spawn(|| {
                let t = Instant::now();
                let res = if cli_mode {
                    inspect_signed_binary_cli(
                        &paths.native,
                        expected_team_ou,
                        NATIVE_BINARY_IDENTIFIER,
                    )
                } else {
                    inspect_signed_binary_native(
                        &paths.native,
                        &paths.native,
                        false,
                        expected_team_ou,
                        NATIVE_BINARY_IDENTIFIER,
                    )
                };
                if timing {
                    eprintln!(
                        "START_TIMING p01_native_ms={:.2}",
                        t.elapsed().as_secs_f64() * 1000.0
                    );
                }
                res
            });
            let t_h = Instant::now();
            let helper = if cli_mode {
                inspect_signed_binary_cli(
                    &paths.helper,
                    expected_team_ou,
                    HELPER_BINARY_IDENTIFIER,
                )?
            } else {
                inspect_signed_binary_native(
                    &paths.helper,
                    &paths.helper,
                    false,
                    expected_team_ou,
                    HELPER_BINARY_IDENTIFIER,
                )?
            };
            if timing {
                eprintln!(
                    "START_TIMING p01_helper_ms={:.2}",
                    t_h.elapsed().as_secs_f64() * 1000.0
                );
            }
            Ok::<_, LocalCoreError>((
                host.join()
                    .map_err(|_| binding_invalid("host check failed"))??,
                native
                    .join()
                    .map_err(|_| binding_invalid("native check failed"))??,
                helper,
            ))
        })?;
        if timing {
            eprintln!(
                "START_TIMING p01_total_ms={:.2}",
                t_p01.elapsed().as_secs_f64() * 1000.0
            );
        }
        let helper_bytes = fs::read(&paths.helper).map_err(|err| {
            binding_invalid(format!(
                "failed to read peer-credential-helper for version verification: {err}"
            ))
        })?;
        validate_helper_version_marker(&helper_bytes, &release)?;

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

#[cfg(test)]
mod diagnostic_tests {
    use super::*;

    #[test]
    fn classify_binding_invalid_distinguishes_all_failure_reasons() {
        assert_eq!(
            classify_binding_invalid(
                "bundle binary or parent directory has insecure group/world write permissions"
            ),
            "bad_permissions_0775"
        );
        assert_eq!(
            classify_binding_invalid("unsafe daemon artifacts"),
            "bad_permissions_0775"
        );
        assert_eq!(
            classify_binding_invalid("bundle binary path contains symlinks or aliases"),
            "symlink_rejected"
        );
        assert_eq!(
            classify_binding_invalid(
                "Security.framework rejected /tmp/a.app: errSecCSSignatureFailed"
            ),
            "tampered_binary"
        );
        assert_eq!(
            classify_binding_invalid("code signing TeamIdentifier mismatch: expected 'A', got 'B'"),
            "wrong_team_or_id"
        );
        assert_eq!(
            classify_binding_invalid("code signing identifier mismatch: expected 'a', got 'b'"),
            "wrong_team_or_id"
        );
        assert_eq!(
            classify_binding_invalid("Process verification did not complete"),
            "verification_timeout"
        );
        assert_eq!(
            classify_binding_invalid("Security.framework could not locate live process 42"),
            "guest_code_unavailable"
        );
        assert_eq!(
            classify_binding_invalid("daemon PID 42 does not own endpoint /tmp/core.sock"),
            "pid_or_endpoint_mismatch"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn transient_guest_lookup_status_never_matches_security_rejections() {
        assert!(mac::is_transient_guest_lookup_status(-67065)); // errSecCSNoSuchCode
        assert!(mac::is_transient_guest_lookup_status(-67046)); // errSecCSNotAHost
        assert!(mac::is_transient_guest_lookup_status(-67048)); // errSecCSInternalError
        assert!(!mac::is_transient_guest_lookup_status(-67050)); // errSecCSSignatureFailed
        assert!(!mac::is_transient_guest_lookup_status(-67030)); // errSecCSUnsigned
        assert!(!mac::is_transient_guest_lookup_status(-67061)); // errSecCSSignatureInvalid
        assert!(!mac::is_transient_guest_lookup_status(-67063)); // errSecCSGuestInvalid
    }
}

//! Native `nsh-updater = "=0.10.1"` update engine with:
//! - Strict fail-closed Ed25519 manifest signature verification (`nsh_updater::Config::check`);
//! - ADR 61 `auto` / `beta` / `stable` channel graduation (`channel.rs`);
//! - `zstd` binary delta-first downloads with automatic full-archive fallback;
//! - `auto_download = false` safety guardrail & hourly background check scheduler;
//! - Download stall watchdog & HTTP `Range` resume (`stall.rs`);
//! - Graceful `PeerRpcClient::shutdown_daemon()` before in-place install & restart;
//! - Pure-Rust Linux `AppImageInstaller` (`appimage.rs`).

#![forbid(unsafe_code)]

pub mod appimage;
pub(crate) mod bridge;
pub mod channel;
pub mod stall;
pub(crate) fn restart_supported() -> bool {
    !cfg!(target_os = "linux") || std::env::var_os("APPIMAGE").is_some_and(|v| !v.is_empty())
}

use std::{
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use reqwest::{
    StatusCode,
    header::{ACCEPT, RANGE},
};

use crate::rpc::PeerRpcClient;

pub use appimage::{
    AppImageError, AppImageInstallResult, AppImageInstaller, validate_appimage_target,
};
pub use channel::{
    ChannelCheckStep, ResolvedFeedChannel, SemVer, UpdateChannelPreference, compare_versions,
    is_graduation_upgrade, is_newer_version, is_prerelease, plan_channel_checks,
};
pub use stall::{
    DEFAULT_HOURLY_CHECK_INTERVAL, DEFAULT_STALL_WINDOW, DownloadProgressTracker,
    DownloadStallWatchdog, HourlyCheckScheduler, UpdaterPhase, format_mb, format_mb_per_sec,
    should_apply_download_progress, should_skip_update_check,
};

/// Default GitHub Releases stable feed URL (overridable for loopback tests / mirrors).
pub const DEFAULT_STABLE_MANIFEST_URL: &str =
    "https://github.com/ly-ccx/Peer-Agent/releases/latest/download/latest.json";

/// Default GitHub Releases Atom feed used to discover the highest prerelease tag
/// (`alpha` / `beta` / `rc`) without GitHub API authentication or 60/hr rate limits,
/// resolving to `<releases_prefix>/download/<tag>/beta.json` and `beta.json.sig`
/// per ADR 166 §7.2.
pub const DEFAULT_BETA_MANIFEST_URL: &str = "https://github.com/ly-ccx/Peer-Agent/releases.atom";

/// Compile-time Ed25519 verifying public key (base64, 32 bytes) injected by release CI
/// via `PEER_NSH_UPDATER_PUBLIC_KEY`.
pub const COMPILED_UPDATER_PUBLIC_KEY: Option<&str> = option_env!("PEER_NSH_UPDATER_PUBLIC_KEY");

/// Optional non-secret fallback public key file committed in `apps/desktop-nsh/build/`.
const EMBEDDED_UPDATER_PUBLIC_KEY_FILE: &str = include_str!("../../build/updater-public-key.txt");

/// Resolves the active compile-time Ed25519 verifying key:
/// 1. `COMPILED_UPDATER_PUBLIC_KEY` (`option_env!("PEER_NSH_UPDATER_PUBLIC_KEY")`), if non-empty;
/// 2. First non-empty, non-comment line in `apps/desktop-nsh/build/updater-public-key.txt`;
/// 3. `None` (callers remain strictly fail-closed and never skip signature verification).
pub fn resolve_public_key_from_sources<'a>(
    compiled_env: Option<&'a str>,
    embedded_file: &'a str,
) -> Option<&'a str> {
    if let Some(key) = compiled_env.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(key);
    }
    embedded_file
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
}

/// Returns the production compile-time Ed25519 verifying key, if configured.
pub fn compiled_updater_public_key() -> Option<&'static str> {
    resolve_public_key_from_sources(
        COMPILED_UPDATER_PUBLIC_KEY,
        EMBEDDED_UPDATER_PUBLIC_KEY_FILE,
    )
}

/// HTTP `Accept` header sent when fetching GitHub Releases Atom feeds.
const ATOM_ACCEPT_HEADER: &str = "application/atom+xml, application/xml, text/xml, */*";

/// Configuration for [`UpdaterService`].
#[derive(Debug, Clone)]
pub struct UpdaterConfig {
    pub app_id: String,
    pub current_version: String,
    pub platform: String,
    pub stable_manifest_url: String,
    pub beta_manifest_url: String,
    /// Base64-encoded 32-byte Ed25519 verifying key (`nsh keygen`'s `.pub`).
    /// Mandatory — unsigned or improperly signed manifests are rejected fail-closed.
    pub public_key: String,
    pub channel_preference: UpdateChannelPreference,
    pub auto_check_enabled: bool,
    /// ADR 61 / ADR 166 hard guardrail: silent checks NEVER auto-download payloads.
    pub auto_download: bool,
    pub check_interval: Duration,
    pub stall_timeout: Duration,
    pub download_dir: PathBuf,
}

impl UpdaterConfig {
    pub fn new(current_version: impl Into<String>, public_key: impl Into<String>) -> Self {
        Self {
            app_id: "com.peeragent.desktop".to_owned(),
            current_version: current_version.into(),
            platform: nsh_updater::platform(),
            stable_manifest_url: DEFAULT_STABLE_MANIFEST_URL.to_owned(),
            beta_manifest_url: DEFAULT_BETA_MANIFEST_URL.to_owned(),
            public_key: public_key.into(),
            channel_preference: UpdateChannelPreference::Auto,
            auto_check_enabled: true,
            auto_download: false,
            check_interval: DEFAULT_HOURLY_CHECK_INTERVAL,
            stall_timeout: DEFAULT_STALL_WINDOW,
            download_dir: std::env::temp_dir().join("peer-agent-updates"),
        }
    }

    /// Production configuration that prefers the compile-time Ed25519 verifying key
    /// (`PEER_NSH_UPDATER_PUBLIC_KEY` or `build/updater-public-key.txt`). When neither
    /// is configured, `public_key` remains empty so [`UpdaterService::check_for_updates`]
    /// fails closed rather than accepting unsigned manifests.
    pub fn for_production(current_version: impl Into<String>) -> Self {
        Self::new(
            current_version,
            compiled_updater_public_key().unwrap_or_default(),
        )
    }

    /// Production configuration using the compiled package version (`CARGO_PKG_VERSION`)
    /// and compiled Ed25519 verifying key.
    pub fn from_compiled_defaults() -> Self {
        Self::for_production(env!("CARGO_PKG_VERSION"))
    }

    pub fn feed_url(&self, channel: ResolvedFeedChannel) -> &str {
        match channel {
            ResolvedFeedChannel::Stable => &self.stable_manifest_url,
            ResolvedFeedChannel::Beta => &self.beta_manifest_url,
        }
    }
}

/// UI-facing immutable snapshot of the native updater state machine.
/// Drives the sidebar footer download ring, tray status summary, and Settings -> Updates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdaterSnapshot {
    pub phase: UpdaterPhase,
    pub channel_preference: UpdateChannelPreference,
    pub resolved_channel: Option<ResolvedFeedChannel>,
    pub graduated_to_stable: bool,
    pub current_version: String,
    pub available_version: Option<String>,
    pub release_notes: Option<String>,
    pub signature_verified: bool,
    pub delta_available: bool,
    pub used_delta: bool,
    pub fell_back_to_full: bool,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub bytes_per_sec: u64,
    /// Download progress in tenths of a percent (`0..=1000` => `0.0%..=100.0%`).
    pub percent_x10: u16,
    pub auto_check_enabled: bool,
    pub auto_download: bool,
    pub staged_archive_path: Option<PathBuf>,
    pub verified_sha256: Option<String>,
    pub last_checked_at_ms: Option<i64>,
    pub error: Option<String>,
}

impl Default for UpdaterSnapshot {
    fn default() -> Self {
        Self {
            phase: UpdaterPhase::Idle,
            channel_preference: UpdateChannelPreference::Auto,
            resolved_channel: None,
            graduated_to_stable: false,
            current_version: env!("CARGO_PKG_VERSION").to_owned(),
            available_version: None,
            release_notes: None,
            signature_verified: false,
            delta_available: false,
            used_delta: false,
            fell_back_to_full: false,
            downloaded_bytes: 0,
            total_bytes: 0,
            bytes_per_sec: 0,
            percent_x10: 0,
            auto_check_enabled: true,
            auto_download: false,
            staged_archive_path: None,
            verified_sha256: None,
            last_checked_at_ms: None,
            error: None,
        }
    }
}

impl UpdaterSnapshot {
    pub fn percent(&self) -> f32 {
        f32::from(self.percent_x10.min(1000)) / 10.0
    }

    pub fn stage_label(&self, zh: bool) -> &'static str {
        self.phase.stage_label(zh)
    }

    pub fn downloaded_mb_label(&self) -> String {
        format_mb(self.downloaded_bytes)
    }

    pub fn total_mb_label(&self) -> String {
        if self.total_bytes == 0 {
            "-- MB".to_owned()
        } else {
            format_mb(self.total_bytes)
        }
    }

    pub fn speed_mb_s_label(&self) -> String {
        format_mb_per_sec(self.bytes_per_sec as f64)
    }

    /// Returns `true` only while an update transfer/verification/stall/ready state
    /// should render the sidebar footer progress ring (zero visual noise when idle).
    pub fn ring_visible(&self) -> bool {
        matches!(
            self.phase,
            UpdaterPhase::DownloadingDelta
                | UpdaterPhase::FallbackFull
                | UpdaterPhase::DownloadingFull
                | UpdaterPhase::Verifying
                | UpdaterPhase::Stalled
                | UpdaterPhase::ReadyToRestart
        )
    }

    /// Compact ring badge text (e.g. `18.4 MB` while downloading, `就绪` / `Ready` when verified).
    pub fn ring_compact_label(&self, zh: bool) -> String {
        match self.phase {
            UpdaterPhase::ReadyToRestart => {
                if zh {
                    "待重启".to_owned()
                } else {
                    "Ready".to_owned()
                }
            }
            UpdaterPhase::Stalled => {
                if zh {
                    "已停滞".to_owned()
                } else {
                    "Stalled".to_owned()
                }
            }
            UpdaterPhase::Verifying => {
                if zh {
                    "验签中".to_owned()
                } else {
                    "Verify".to_owned()
                }
            }
            _ => self.downloaded_mb_label(),
        }
    }

    /// Detailed hover tooltip showing package size, transferred MB, transfer speed,
    /// and delta / full-fallback / verification stage.
    pub fn progress_tooltip(&self, zh: bool) -> String {
        let ver = self.available_version.as_deref().unwrap_or("new");
        let stage = self.stage_label(zh);
        if self.phase == UpdaterPhase::ReadyToRestart {
            return if zh {
                format!(
                    "v{ver} · {stage} · 包体 {} · Ed25519 验签通过",
                    self.total_mb_label()
                )
            } else {
                format!(
                    "v{ver} · {stage} · Package {} · Ed25519 verified",
                    self.total_mb_label()
                )
            };
        }
        let fallback_hint = if self.fell_back_to_full {
            if zh {
                " · 已回退整包"
            } else {
                " · Full fallback"
            }
        } else if self.used_delta {
            if zh {
                " · 增量差分"
            } else {
                " · Incremental delta"
            }
        } else {
            ""
        };
        format!(
            "v{ver} · {stage}{fallback_hint} · {} / {} · {}",
            self.downloaded_mb_label(),
            self.total_mb_label(),
            self.speed_mb_s_label()
        )
    }
}

/// Errors emitted by [`UpdaterService`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdaterError {
    Config(String),
    Http(String),
    SignatureRejected(String),
    Manifest(String),
    Download(String),
    Stalled(String),
    DaemonShutdownFailed(String),
    Install(String),
    Io(String),
}

impl std::fmt::Display for UpdaterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Config(m) => write!(f, "updater config error: {m}"),
            Self::Http(m) => write!(f, "updater http error: {m}"),
            Self::SignatureRejected(m) => write!(f, "Ed25519 signature rejected: {m}"),
            Self::Manifest(m) => write!(f, "updater manifest error: {m}"),
            Self::Download(m) => write!(f, "updater download error: {m}"),
            Self::Stalled(m) => write!(f, "updater download stalled: {m}"),
            Self::DaemonShutdownFailed(m) => {
                write!(f, "peer-native daemon graceful shutdown failed: {m}")
            }
            Self::Install(m) => write!(f, "updater install error: {m}"),
            Self::Io(m) => write!(f, "updater I/O error: {m}"),
        }
    }
}

impl std::error::Error for UpdaterError {}

/// Target installation backend passed to [`UpdaterService::install_and_restart`].
#[derive(Debug, Clone)]
pub enum InstallTarget {
    /// Replaces a directory or macOS `.app` bundle via `nsh_updater::install::Installation`.
    Directory { root: PathBuf, executable: PathBuf },
    /// Replaces a Linux `$APPIMAGE` file atomically via [`AppImageInstaller`].
    AppImage(AppImageInstaller),
}

/// Verified outcome of [`UpdaterService::install_and_restart`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallOutcome {
    pub daemon_shutdown_confirmed: bool,
    pub restart_executable: PathBuf,
    pub used_appimage: bool,
}

fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Gracefully shuts down `peer-native` over the high-priority control lane before
/// swapping binaries on disk so SQLite WAL checkpoints cleanly and no orphan remains.
pub async fn shutdown_peer_daemon_gracefully(
    client: &PeerRpcClient,
    timeout: Duration,
) -> Result<(), String> {
    match tokio::time::timeout(timeout, client.shutdown_daemon()).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(err)) => Err(format!("core.shutdown rpc failed: {err}")),
        Err(_) => Err(format!(
            "timed out waiting {}ms for peer-native graceful shutdown",
            timeout.as_millis()
        )),
    }
}

/// Native `nsh-updater = "=0.10.1"` service owning check, verify, delta/full download,
/// stall recovery, and graceful daemon-shutdown + install orchestration.
pub struct UpdaterService {
    config: UpdaterConfig,
    http: reqwest::Client,
    snapshot: UpdaterSnapshot,
    available: Option<nsh_updater::Available>,
    scheduler: HourlyCheckScheduler,
    partial_full_buffer: Vec<u8>,
}

impl UpdaterService {
    pub fn new(mut config: UpdaterConfig) -> Result<Self, UpdaterError> {
        // Hard invariant: never allow silent auto-download.
        config.auto_download = false;
        let http = reqwest::Client::builder()
            .user_agent(format!("PeerAgent/{}", config.current_version))
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(40))
            .build()
            .map_err(|err| UpdaterError::Config(format!("build reqwest client: {err}")))?;

        let snapshot = UpdaterSnapshot {
            phase: UpdaterPhase::Idle,
            channel_preference: config.channel_preference,
            current_version: config.current_version.clone(),
            auto_check_enabled: config.auto_check_enabled,
            auto_download: false,
            ..UpdaterSnapshot::default()
        };
        let scheduler = HourlyCheckScheduler::new(config.auto_check_enabled, config.check_interval);

        Ok(Self {
            config,
            http,
            snapshot,
            available: None,
            scheduler,
            partial_full_buffer: Vec::new(),
        })
    }

    pub fn config(&self) -> &UpdaterConfig {
        &self.config
    }

    pub fn snapshot(&self) -> &UpdaterSnapshot {
        &self.snapshot
    }

    pub fn available(&self) -> Option<&nsh_updater::Available> {
        self.available.as_ref()
    }

    pub fn scheduler(&self) -> &HourlyCheckScheduler {
        &self.scheduler
    }

    pub fn set_channel_preference(&mut self, pref: UpdateChannelPreference) {
        self.config.channel_preference = pref;
        self.snapshot.channel_preference = pref;
    }

    pub fn set_auto_check_enabled(&mut self, enabled: bool) {
        self.config.auto_check_enabled = enabled;
        self.snapshot.auto_check_enabled = enabled;
        self.scheduler.set_enabled(enabled);
    }

    /// Runs an automatic hourly update check only when enabled, unlocked, and due.
    pub async fn maybe_run_scheduled_check(
        &mut self,
        now: Instant,
    ) -> Result<Option<UpdaterSnapshot>, UpdaterError> {
        if !self.scheduler.is_due(now, self.snapshot.phase) {
            return Ok(None);
        }
        self.scheduler.record_check(now);
        self.check_for_updates().await.map(Some)
    }

    /// Checks update feeds according to ADR 61 with strict fail-closed Ed25519 verification.
    /// Guarantees `auto_download == false` (fetches manifests & signatures only, never payloads).
    pub async fn check_for_updates(&mut self) -> Result<UpdaterSnapshot, UpdaterError> {
        if should_skip_update_check(self.snapshot.phase) {
            return Ok(self.snapshot.clone());
        }
        if self.config.public_key.trim().is_empty() {
            let msg = "Ed25519 public_key is required (fail-closed)".to_owned();
            self.snapshot.phase = UpdaterPhase::Error;
            self.snapshot.signature_verified = false;
            self.snapshot.error = Some(msg.clone());
            return Err(UpdaterError::Config(msg));
        }

        self.snapshot.phase = UpdaterPhase::Checking;
        self.snapshot.error = None;
        self.snapshot.auto_download = false;

        let plan =
            plan_channel_checks(self.config.channel_preference, &self.config.current_version);
        let mut last_non_security_err: Option<UpdaterError> = None;

        for (idx, step) in plan.iter().enumerate() {
            let configured_feed_url = self.config.feed_url(step.feed).to_owned();
            let (resolved_manifest_url, discovered_atom_tag) = if configured_feed_url
                .ends_with(".atom")
            {
                let atom_resp = match self
                    .http
                    .get(&configured_feed_url)
                    .header(ACCEPT, ATOM_ACCEPT_HEADER)
                    .send()
                    .await
                {
                    Ok(r) => r,
                    Err(err) => {
                        last_non_security_err = Some(UpdaterError::Http(format!(
                            "fetch atom feed {configured_feed_url}: {err}"
                        )));
                        if idx + 1 < plan.len() {
                            continue;
                        }
                        break;
                    }
                };
                if atom_resp.status() == StatusCode::NOT_FOUND && idx + 1 < plan.len() {
                    continue;
                }
                if !atom_resp.status().is_success() {
                    last_non_security_err = Some(UpdaterError::Http(format!(
                        "atom feed HTTP {} from {configured_feed_url}",
                        atom_resp.status()
                    )));
                    if idx + 1 < plan.len() {
                        continue;
                    }
                    break;
                }
                let atom_bytes = atom_resp
                    .bytes()
                    .await
                    .map_err(|err| UpdaterError::Http(format!("read atom feed body: {err}")))?;
                let atom_xml = String::from_utf8_lossy(&atom_bytes);
                let Some(selected_tag) = select_highest_preview_tag_from_atom(&atom_xml) else {
                    // No published prerelease tags on the Atom feed -> treat this step as
                    // up-to-date without raising an error.
                    self.snapshot.resolved_channel = Some(step.feed);
                    continue;
                };
                let Some(beta_manifest_url) =
                    build_beta_manifest_url_from_atom(&configured_feed_url, &selected_tag)
                else {
                    let msg = format!(
                        "cannot derive beta.json URL from atom feed {configured_feed_url:?} and tag {selected_tag:?}"
                    );
                    self.snapshot.phase = UpdaterPhase::Error;
                    self.snapshot.signature_verified = false;
                    self.snapshot.error = Some(msg.clone());
                    return Err(UpdaterError::Config(msg));
                };
                (beta_manifest_url, Some(selected_tag))
            } else {
                (configured_feed_url, None)
            };

            let mut nsh_cfg = nsh_updater::Config::default();
            nsh_cfg.id = self.config.app_id.clone();
            nsh_cfg.version = self.config.current_version.clone();
            nsh_cfg.url = Some(resolved_manifest_url);
            nsh_cfg.public_key = Some(self.config.public_key.clone());

            if let Err(err) = nsh_cfg.validate() {
                let msg = err.to_string();
                self.snapshot.phase = UpdaterPhase::Error;
                self.snapshot.signature_verified = false;
                self.snapshot.error = Some(msg.clone());
                return Err(UpdaterError::Config(msg));
            }

            // `nsh-updater = "=0.10.1"` returns `self.url` verbatim from `manifest_url()`,
            // but `Config::signature_url()` hardcodes `latest.json.sig`. Compute the exact
            // detached signature URL (`beta.json.sig` or `latest.json.sig`) directly.
            let manifest_url = nsh_cfg.manifest_url();
            let sig_url = detached_signature_url(&manifest_url);

            let manifest_resp = match self.http.get(&manifest_url).send().await {
                Ok(r) => r,
                Err(err) => {
                    last_non_security_err =
                        Some(UpdaterError::Http(format!("fetch {manifest_url}: {err}")));
                    if idx + 1 < plan.len() {
                        continue;
                    }
                    break;
                }
            };
            if manifest_resp.status() == StatusCode::NOT_FOUND && idx + 1 < plan.len() {
                continue;
            }
            if !manifest_resp.status().is_success() {
                last_non_security_err = Some(UpdaterError::Http(format!(
                    "manifest HTTP {} from {manifest_url}",
                    manifest_resp.status()
                )));
                if idx + 1 < plan.len() {
                    continue;
                }
                break;
            }
            let manifest_bytes = manifest_resp
                .bytes()
                .await
                .map_err(|err| UpdaterError::Http(format!("read manifest body: {err}")))?;

            let sig_resp =
                self.http.get(&sig_url).send().await.map_err(|err| {
                    UpdaterError::Http(format!("fetch signature {sig_url}: {err}"))
                })?;
            if !sig_resp.status().is_success() {
                let msg = format!(
                    "missing or rejected detached signature HTTP {} from {sig_url}",
                    sig_resp.status()
                );
                self.snapshot.phase = UpdaterPhase::Error;
                self.snapshot.signature_verified = false;
                self.snapshot.error = Some(msg.clone());
                return Err(UpdaterError::SignatureRejected(msg));
            }
            let sig_bytes = sig_resp
                .bytes()
                .await
                .map_err(|err| UpdaterError::Http(format!("read signature body: {err}")))?;

            // Fail-closed Ed25519 verification via `nsh-updater = "=0.10.1"`.
            let checked = nsh_cfg.check(&manifest_bytes, Some(&sig_bytes), &self.config.platform);
            match checked {
                Ok(Some(avail)) => {
                    // Fail-closed anti-tampering binding: when discovered from an Atom release
                    // feed tag, the signed manifest's version MUST match the selected tag.
                    if let Some(ref selected_tag) = discovered_atom_tag
                        && strip_leading_v(&avail.version) != strip_leading_v(selected_tag)
                    {
                        let msg = format!(
                            "manifest version {:?} does not match discovered release tag {:?}",
                            avail.version, selected_tag
                        );
                        self.snapshot.phase = UpdaterPhase::Error;
                        self.snapshot.signature_verified = false;
                        self.snapshot.available_version = None;
                        self.snapshot.error = Some(msg.clone());
                        self.available = None;
                        return Err(UpdaterError::Manifest(msg));
                    }

                    // Double-check strict SemVer > current (anti-downgrade guard).
                    if !is_newer_version(&avail.version, &self.config.current_version)
                        .unwrap_or(false)
                    {
                        continue;
                    }
                    let graduated = is_graduation_upgrade(
                        self.config.channel_preference,
                        &self.config.current_version,
                        step.feed,
                        &avail.version,
                    );
                    let total_bytes = avail
                        .delta
                        .as_ref()
                        .map(|d| d.size)
                        .or(avail.size)
                        .unwrap_or(0);
                    self.snapshot.phase = UpdaterPhase::Available;
                    self.snapshot.resolved_channel = Some(step.feed);
                    self.snapshot.graduated_to_stable = graduated;
                    self.snapshot.available_version = Some(avail.version.clone());
                    self.snapshot.release_notes = avail.notes.clone();
                    self.snapshot.signature_verified = true;
                    self.snapshot.delta_available = avail.delta.is_some();
                    self.snapshot.used_delta = false;
                    self.snapshot.fell_back_to_full = false;
                    self.snapshot.downloaded_bytes = 0;
                    self.snapshot.total_bytes = total_bytes;
                    self.snapshot.bytes_per_sec = 0;
                    self.snapshot.percent_x10 = 0;
                    self.snapshot.staged_archive_path = None;
                    self.snapshot.verified_sha256 = None;
                    self.snapshot.last_checked_at_ms = Some(now_unix_ms());
                    self.snapshot.error = None;
                    self.partial_full_buffer.clear();
                    self.available = Some(avail);
                    return Ok(self.snapshot.clone());
                }
                Ok(None) => {
                    // Valid signature, no newer version on this channel; continue fallback if any.
                    self.snapshot.signature_verified = true;
                    self.snapshot.resolved_channel = Some(step.feed);
                }
                Err(nsh_updater::Error::Manifest(msg)) => {
                    // Tampered manifest or invalid signature MUST fail closed immediately
                    // and never silently fall back to another feed.
                    self.snapshot.phase = UpdaterPhase::Error;
                    self.snapshot.signature_verified = false;
                    self.snapshot.available_version = None;
                    self.snapshot.error = Some(msg.clone());
                    self.available = None;
                    return Err(UpdaterError::SignatureRejected(msg));
                }
                Err(err) => {
                    let msg = err.to_string();
                    self.snapshot.phase = UpdaterPhase::Error;
                    self.snapshot.signature_verified = false;
                    self.snapshot.error = Some(msg.clone());
                    return Err(UpdaterError::Manifest(msg));
                }
            }
        }

        if let Some(err) = last_non_security_err {
            self.snapshot.phase = UpdaterPhase::Error;
            self.snapshot.error = Some(err.to_string());
            self.snapshot.last_checked_at_ms = Some(now_unix_ms());
            return Err(err);
        }

        self.snapshot.phase = UpdaterPhase::UpToDate;
        self.snapshot.available_version = None;
        self.snapshot.delta_available = false;
        self.snapshot.last_checked_at_ms = Some(now_unix_ms());
        self.snapshot.error = None;
        self.available = None;
        Ok(self.snapshot.clone())
    }

    /// Downloads and cryptographically verifies the available update payload.
    ///
    /// - Tries `zstd` binary delta first whenever `!force_full`, a matching `delta` exists
    ///   in the signed manifest, and `installed_app_root` is provided.
    /// - On any delta base mismatch, corrupt delta bytes, or patch hash failure, automatically
    ///   transitions to [`UpdaterPhase::FallbackFull`] and downloads the full archive.
    /// - Monitors every chunk with [`DownloadStallWatchdog`]: on stall timeout, transitions
    ///   honestly to [`UpdaterPhase::Stalled`] preserving partial bytes for Range resume.
    pub async fn download_update<F>(
        &mut self,
        installed_app_root: Option<&Path>,
        force_full: bool,
        mut on_progress: F,
    ) -> Result<PathBuf, UpdaterError>
    where
        F: FnMut(&UpdaterSnapshot),
    {
        if !self.snapshot.signature_verified {
            return Err(UpdaterError::SignatureRejected(
                "cannot download before Ed25519 manifest verification succeeds".to_owned(),
            ));
        }
        let Some(avail) = self.available.clone() else {
            return Err(UpdaterError::Config(
                "no verified update is currently available".to_owned(),
            ));
        };

        fs::create_dir_all(&self.config.download_dir)
            .map_err(|err| UpdaterError::Io(format!("create download dir: {err}")))?;

        let mut tried_delta_and_fell_back = false;

        if !force_full && let (Some(delta), Some(root)) = (avail.delta.as_ref(), installed_app_root)
        {
            self.snapshot.phase = UpdaterPhase::DownloadingDelta;
            self.snapshot.used_delta = true;
            self.snapshot.fell_back_to_full = false;
            self.snapshot.downloaded_bytes = 0;
            self.snapshot.total_bytes = delta.size;
            self.snapshot.percent_x10 = 0;
            self.snapshot.error = None;
            on_progress(&self.snapshot);

            match self
                .try_delta_download_and_apply(root, delta, &avail.version, &mut on_progress)
                .await
            {
                Ok(patched_path) => {
                    self.snapshot.phase = UpdaterPhase::ReadyToRestart;
                    self.snapshot.used_delta = true;
                    self.snapshot.fell_back_to_full = false;
                    self.snapshot.percent_x10 = 1000;
                    self.snapshot.staged_archive_path = Some(patched_path.clone());
                    self.snapshot.verified_sha256 = Some(delta.result.clone());
                    self.snapshot.error = None;
                    on_progress(&self.snapshot);
                    return Ok(patched_path);
                }
                Err(UpdaterError::Stalled(msg)) => {
                    self.snapshot.phase = UpdaterPhase::Stalled;
                    self.snapshot.error = Some(msg.clone());
                    on_progress(&self.snapshot);
                    return Err(UpdaterError::Stalled(msg));
                }
                Err(_) => {
                    // Automatic full-archive fallback on base mismatch / corrupt delta / patch error.
                    tried_delta_and_fell_back = true;
                    self.snapshot.phase = UpdaterPhase::FallbackFull;
                    self.snapshot.used_delta = false;
                    self.snapshot.fell_back_to_full = true;
                    self.snapshot.downloaded_bytes = 0;
                    self.snapshot.total_bytes = avail.size.unwrap_or(0);
                    self.snapshot.percent_x10 = 0;
                    on_progress(&self.snapshot);
                }
            }
        }

        let Some(expected_sha256) = avail.sha256.clone() else {
            let msg = "manifest asset has no sha256 digest (fail-closed)".to_owned();
            self.snapshot.phase = UpdaterPhase::Error;
            self.snapshot.error = Some(msg.clone());
            on_progress(&self.snapshot);
            return Err(UpdaterError::Download(msg));
        };

        self.snapshot.phase = if tried_delta_and_fell_back {
            UpdaterPhase::FallbackFull
        } else {
            UpdaterPhase::DownloadingFull
        };
        self.snapshot.used_delta = false;
        self.snapshot.fell_back_to_full = tried_delta_and_fell_back;
        self.snapshot.total_bytes = avail.size.unwrap_or(0);
        self.snapshot.error = None;
        on_progress(&self.snapshot);

        let full_bytes = match self
            .download_bytes_with_watchdog(
                &avail.url,
                &expected_sha256,
                avail.size,
                true,
                &mut on_progress,
            )
            .await
        {
            Ok(bytes) => bytes,
            Err(UpdaterError::Stalled(msg)) => {
                self.snapshot.phase = UpdaterPhase::Stalled;
                self.snapshot.error = Some(msg.clone());
                on_progress(&self.snapshot);
                return Err(UpdaterError::Stalled(msg));
            }
            Err(err) => {
                self.snapshot.phase = UpdaterPhase::Error;
                self.snapshot.error = Some(err.to_string());
                on_progress(&self.snapshot);
                return Err(err);
            }
        };

        self.snapshot.phase = UpdaterPhase::Verifying;
        on_progress(&self.snapshot);

        let ext = archive_extension_from_url(&avail.url);
        let out_path = self.config.download_dir.join(format!(
            "peer-update-{}{ext}",
            sanitize_version(&avail.version)
        ));
        write_file_atomically(&out_path, &full_bytes)?;
        self.partial_full_buffer.clear();

        self.snapshot.phase = UpdaterPhase::ReadyToRestart;
        self.snapshot.downloaded_bytes = full_bytes.len() as u64;
        self.snapshot.total_bytes = full_bytes.len() as u64;
        self.snapshot.percent_x10 = 1000;
        self.snapshot.staged_archive_path = Some(out_path.clone());
        self.snapshot.verified_sha256 = Some(expected_sha256);
        self.snapshot.error = None;
        on_progress(&self.snapshot);
        Ok(out_path)
    }

    async fn try_delta_download_and_apply<F>(
        &mut self,
        installed_app_root: &Path,
        delta: &nsh_updater::Delta,
        target_version: &str,
        on_progress: &mut F,
    ) -> Result<PathBuf, UpdaterError>
    where
        F: FnMut(&UpdaterSnapshot),
    {
        let mut reference_tar = Vec::new();
        let actual_base_sha = nsh_updater::delta::base(installed_app_root, &mut reference_tar)
            .map_err(|err| UpdaterError::Download(format!("build delta base: {err}")))?;
        if actual_base_sha != delta.base.to_ascii_lowercase() {
            return Err(UpdaterError::Download(format!(
                "delta base mismatch: installed {actual_base_sha}, expected {}",
                delta.base
            )));
        }

        let patch_bytes = self
            .download_bytes_with_watchdog(
                &delta.url,
                &delta.sha256,
                Some(delta.size),
                false,
                on_progress,
            )
            .await?;

        self.snapshot.phase = UpdaterPhase::Verifying;
        on_progress(&self.snapshot);

        let mut patched_tar = Vec::new();
        nsh_updater::delta::apply(
            &reference_tar,
            &patch_bytes[..],
            &mut patched_tar,
            &delta.result,
        )
        .map_err(|err| UpdaterError::Download(format!("apply zstd delta: {err}")))?;

        let out_path = self.config.download_dir.join(format!(
            "peer-update-{}-patched.tar",
            sanitize_version(target_version)
        ));
        write_file_atomically(&out_path, &patched_tar)?;
        Ok(out_path)
    }

    async fn download_bytes_with_watchdog<F>(
        &mut self,
        url: &str,
        expected_sha256: &str,
        expected_size: Option<u64>,
        allow_resume: bool,
        on_progress: &mut F,
    ) -> Result<Vec<u8>, UpdaterError>
    where
        F: FnMut(&UpdaterSnapshot),
    {
        let mut req = self.http.get(url);
        let resume_offset = if allow_resume && !self.partial_full_buffer.is_empty() {
            let offset = self.partial_full_buffer.len() as u64;
            req = req.header(RANGE, format!("bytes={offset}-"));
            offset
        } else {
            0
        };

        let mut resp = tokio::time::timeout(self.config.stall_timeout, req.send())
            .await
            .map_err(|_| {
                UpdaterError::Stalled(format!(
                    "connection stalled after {}ms requesting {url}",
                    self.config.stall_timeout.as_millis()
                ))
            })?
            .map_err(|err| UpdaterError::Http(format!("GET {url}: {err}")))?;

        let mut buf = if resume_offset > 0 && resp.status() == StatusCode::PARTIAL_CONTENT {
            std::mem::take(&mut self.partial_full_buffer)
        } else {
            self.partial_full_buffer.clear();
            if !resp.status().is_success() {
                return Err(UpdaterError::Http(format!(
                    "HTTP {} downloading {url}",
                    resp.status()
                )));
            }
            Vec::new()
        };

        let total_hint = expected_size.or_else(|| {
            resp.content_length()
                .map(|cl| cl.saturating_add(buf.len() as u64))
        });

        let mut verifier = nsh_updater::Download::new(expected_sha256, expected_size);
        if !buf.is_empty() {
            verifier
                .update(&buf)
                .map_err(|err| UpdaterError::Download(err.to_string()))?;
        }

        let start = Instant::now();
        let mut watchdog = DownloadStallWatchdog::start_at(self.config.stall_timeout, start);
        let mut tracker = DownloadProgressTracker::start_at(total_hint.unwrap_or(0), start);
        if !buf.is_empty() {
            tracker.update(buf.len() as u64, total_hint, start);
        }

        loop {
            let now = Instant::now();
            let remaining = watchdog.remaining_at(now);
            if remaining.is_zero() || watchdog.evaluate_at(now) {
                if allow_resume {
                    self.partial_full_buffer = buf;
                }
                return Err(UpdaterError::Stalled(format!(
                    "no download bytes received within {}ms",
                    self.config.stall_timeout.as_millis()
                )));
            }

            let next_chunk = tokio::time::timeout(remaining, resp.chunk()).await;
            match next_chunk {
                Err(_) => {
                    let _ = watchdog.evaluate_at(Instant::now());
                    if allow_resume {
                        self.partial_full_buffer = buf;
                    }
                    return Err(UpdaterError::Stalled(format!(
                        "download stream stalled after {}ms at {} bytes",
                        self.config.stall_timeout.as_millis(),
                        self.snapshot.downloaded_bytes
                    )));
                }
                Ok(Err(err)) => {
                    if allow_resume {
                        self.partial_full_buffer = buf;
                    }
                    return Err(UpdaterError::Http(format!("stream read error: {err}")));
                }
                Ok(Ok(None)) => break,
                Ok(Ok(Some(chunk))) => {
                    if chunk.is_empty() {
                        continue;
                    }
                    let tick = Instant::now();
                    watchdog.notify_progress_at(tick);
                    let received = verifier
                        .update(&chunk)
                        .map_err(|err| UpdaterError::Download(err.to_string()))?;
                    buf.extend_from_slice(&chunk);
                    tracker.update(received, total_hint, tick);

                    if should_apply_download_progress(self.snapshot.phase) {
                        self.snapshot.downloaded_bytes = tracker.transferred_bytes();
                        self.snapshot.total_bytes = tracker.total_bytes();
                        self.snapshot.bytes_per_sec =
                            tracker.bytes_per_sec().max(0.0).round() as u64;
                        self.snapshot.percent_x10 =
                            (tracker.percent() * 10.0).clamp(0.0, 1000.0).round() as u16;
                        on_progress(&self.snapshot);
                    }
                }
            }
        }

        watchdog.stop();
        verifier
            .finish()
            .map_err(|err| UpdaterError::Download(err.to_string()))?;
        Ok(buf)
    }

    /// Gracefully shuts down `peer-native` FIRST (so SQLite WAL checkpoints and no
    /// orphan daemon lingers), then installs the verified staged package and returns
    /// the executable path to restart.
    pub async fn install_and_restart<S, Fut>(
        &mut self,
        shutdown_daemon: S,
        target: InstallTarget,
    ) -> Result<InstallOutcome, UpdaterError>
    where
        S: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<(), String>>,
    {
        if self.snapshot.phase != UpdaterPhase::ReadyToRestart {
            return Err(UpdaterError::Install(format!(
                "update is not ready to install (phase={})",
                self.snapshot.phase.as_str()
            )));
        }
        let Some(staged_path) = self.snapshot.staged_archive_path.clone() else {
            return Err(UpdaterError::Install(
                "missing verified staged update archive".to_owned(),
            ));
        };

        let hash = self
            .snapshot
            .verified_sha256
            .as_deref()
            .filter(|_| self.snapshot.signature_verified)
            .ok_or_else(|| UpdaterError::Install("Missing verification".into()))?;
        let mut verifier = nsh_updater::Download::new(hash, None);
        let bytes = fs::read(&staged_path).map_err(|e| UpdaterError::Io(e.to_string()))?;
        verifier
            .update(&bytes)
            .and_then(|_| verifier.finish())
            .map_err(|e| UpdaterError::Install(e.to_string()))?;
        drop(bytes);
        self.snapshot.phase = UpdaterPhase::Installing;
        self.snapshot.error = None;

        // Mandatory pre-install hook: shut down `peer-native` cleanly before mutating binaries.
        if let Err(err) = shutdown_daemon().await {
            self.snapshot.phase = UpdaterPhase::Error;
            self.snapshot.error = Some(err.clone());
            return Err(UpdaterError::DaemonShutdownFailed(err));
        }

        match target {
            InstallTarget::Directory { root, executable } => {
                let installation =
                    nsh_updater::install::Installation::directory(&root, &executable).ok_or_else(
                        || {
                            UpdaterError::Install(format!(
                                "executable {} is not inside {}",
                                executable.display(),
                                root.display()
                            ))
                        },
                    )?;
                let restart_executable = installation
                    .install(&staged_path)
                    .map_err(|err| UpdaterError::Install(err.to_string()))?;
                Ok(InstallOutcome {
                    daemon_shutdown_confirmed: true,
                    restart_executable,
                    used_appimage: false,
                })
            }
            InstallTarget::AppImage(installer) => {
                let res = installer
                    .install_verified_file(&staged_path)
                    .map_err(|err| UpdaterError::Install(err.to_string()))?;
                Ok(InstallOutcome {
                    daemon_shutdown_confirmed: true,
                    restart_executable: res.restart_executable,
                    used_appimage: true,
                })
            }
        }
    }
}

fn sanitize_version(ver: &str) -> String {
    ver.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn archive_extension_from_url(url: &str) -> &'static str {
    let clean = url.split(['?', '#']).next().unwrap_or(url);
    let lower = clean.to_ascii_lowercase();
    if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        ".tar.gz"
    } else if lower.ends_with(".tar") {
        ".tar"
    } else if lower.ends_with(".zip") {
        ".zip"
    } else if lower.ends_with(".appimage") {
        ".AppImage"
    } else {
        ".tar"
    }
}

fn write_file_atomically(path: &Path, bytes: &[u8]) -> Result<(), UpdaterError> {
    let parent = path
        .parent()
        .ok_or_else(|| UpdaterError::Io("staging file has no parent directory".to_owned()))?;
    fs::create_dir_all(parent).map_err(|err| UpdaterError::Io(err.to_string()))?;
    let tmp = parent.join(format!(
        ".peer-stage-{}-{}.tmp",
        std::process::id(),
        now_unix_ms()
    ));
    let mut f = fs::File::create_new(&tmp).map_err(|err| UpdaterError::Io(err.to_string()))?;
    f.write_all(bytes)
        .map_err(|err| UpdaterError::Io(err.to_string()))?;
    f.flush().map_err(|err| UpdaterError::Io(err.to_string()))?;
    f.sync_all()
        .map_err(|err| UpdaterError::Io(err.to_string()))?;
    drop(f);
    fs::rename(&tmp, path).map_err(|err| {
        let _ = fs::remove_file(&tmp);
        UpdaterError::Io(err.to_string())
    })
}

/// Computes the exact detached Ed25519 signature URL paired with `manifest_url`
/// (`.../beta.json` -> `.../beta.json.sig`, `.../latest.json` -> `.../latest.json.sig`).
pub fn detached_signature_url(manifest_url: &str) -> String {
    if let Some(idx) = manifest_url.find(['?', '#']) {
        format!("{}.sig{}", &manifest_url[..idx], &manifest_url[idx..])
    } else {
        format!("{manifest_url}.sig")
    }
}

/// Validates a GitHub release tag extracted from `releases.atom`.
/// Accepts strict ASCII SemVer-safe characters only; rejects empty, `/`, `\`, `..`, `?`, `#`,
/// whitespace, or non-ASCII characters fail-closed.
pub fn is_valid_release_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= 128
        && !tag.contains("..")
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'+'))
}

/// Derives the same-origin `beta.json` manifest URL from an Atom feed URL and validated tag.
///
/// Example:
/// `https://github.com/ly-ccx/Peer-Agent/releases.atom` + `v0.2.0-rc.2`
/// -> `https://github.com/ly-ccx/Peer-Agent/releases/download/v0.2.0-rc.2/beta.json`
pub fn build_beta_manifest_url_from_atom(atom_url: &str, tag: &str) -> Option<String> {
    if !is_valid_release_tag(tag) {
        return None;
    }
    let prefix = atom_url.strip_suffix(".atom")?;
    if prefix.is_empty() {
        return None;
    }
    Some(format!("{prefix}/download/{tag}/beta.json"))
}

fn strip_leading_v(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed)
}

fn extract_href_from_link_tag(link_tag: &str) -> Option<&str> {
    let bytes = link_tag.as_bytes();
    let mut i = 0usize;
    while i + 4 <= bytes.len() {
        let starts_at_attr_boundary = i > 0 && bytes[i - 1].is_ascii_whitespace();
        if starts_at_attr_boundary && bytes[i..i + 4].eq_ignore_ascii_case(b"href") {
            let mut j = i + 4;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'=' {
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && matches!(bytes[j], b'"' | b'\'') {
                    let quote = bytes[j];
                    let val_start = j + 1;
                    let mut val_end = val_start;
                    while val_end < bytes.len() && bytes[val_end] != quote {
                        val_end += 1;
                    }
                    if val_end < bytes.len() {
                        return link_tag.get(val_start..val_end);
                    }
                }
            }
        }
        i += 1;
    }
    None
}

fn extract_release_tag_from_href(href: &str) -> Option<&str> {
    const MARKER: &str = "/releases/tag/";
    let idx = href.find(MARKER)?;
    let candidate = &href[idx + MARKER.len()..];
    is_valid_release_tag(candidate).then_some(candidate)
}

/// Parses a GitHub Releases Atom XML feed and returns the highest valid prerelease tag
/// whose first prerelease identifier is `alpha`, `beta`, or `rc` (case-insensitive).
/// Formal stable tags and malformed/unsafe tags are ignored.
pub fn select_highest_preview_tag_from_atom(atom_xml: &str) -> Option<String> {
    let mut best: Option<(SemVer, String)> = None;
    let mut rest = atom_xml;

    while let Some(open_idx) = rest.find("<entry") {
        let after_open = &rest[open_idx + "<entry".len()..];
        let is_entry_tag = after_open
            .as_bytes()
            .first()
            .is_some_and(|b| *b == b'>' || b.is_ascii_whitespace());
        if !is_entry_tag {
            rest = after_open;
            continue;
        }
        let Some(tag_end) = after_open.find('>') else {
            break;
        };
        let entry_body_start = &after_open[tag_end + 1..];
        let Some(close_idx) = entry_body_start.find("</entry>") else {
            break;
        };
        let entry_body = &entry_body_start[..close_idx];
        rest = &entry_body_start[close_idx + "</entry>".len()..];

        let mut link_scan = entry_body;
        while let Some(link_idx) = link_scan.find("<link") {
            let after_link = &link_scan[link_idx + "<link".len()..];
            let is_link_tag = after_link
                .as_bytes()
                .first()
                .is_some_and(|b| b.is_ascii_whitespace() || *b == b'>');
            if !is_link_tag {
                link_scan = after_link;
                continue;
            }
            let Some(link_end) = after_link.find('>') else {
                break;
            };
            let link_attrs = &after_link[..link_end];
            link_scan = &after_link[link_end + 1..];

            let Some(href) = extract_href_from_link_tag(link_attrs) else {
                continue;
            };
            let Some(tag) = extract_release_tag_from_href(href) else {
                continue;
            };
            let Ok(parsed) = SemVer::parse(tag) else {
                continue;
            };
            if !parsed.is_preview_lane() {
                continue;
            }
            let replace = match &best {
                None => true,
                Some((cur_ver, _)) => parsed > *cur_ver,
            };
            if replace {
                best = Some((parsed, tag.to_owned()));
            }
        }
    }

    best.map(|(_, tag)| tag)
}

#[cfg(test)]
mod atom_tests {
    use super::*;

    #[test]
    fn atom_parser_selects_highest_preview_tag_and_rejects_stable_or_unsafe_tags() {
        let feed = r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <entry>
    <link rel="alternate" type="text/html" href="https://github.com/ly-ccx/Peer-Agent/releases/tag/v0.2.0"/>
  </entry>
  <entry>
    <link rel="alternate" type="text/html" href="https://github.com/ly-ccx/Peer-Agent/releases/tag/v0.2.0-rc.1"/>
  </entry>
  <entry>
    <link href='https://github.com/ly-ccx/Peer-Agent/releases/tag/v0.2.0-rc.2' rel='alternate'/>
  </entry>
  <entry>
    <link rel="alternate" href="https://github.com/ly-ccx/Peer-Agent/releases/tag/v0.2.0-beta.9"/>
  </entry>
  <entry>
    <link rel="alternate" href="https://github.com/ly-ccx/Peer-Agent/releases/tag/v9.9.9-rc.1/../evil"/>
  </entry>
  <entry>
    <link rel="alternate" href="https://github.com/ly-ccx/Peer-Agent/releases/tag/v9.9.9-rc.1?x=1"/>
  </entry>
  <entry>
    <link rel="alternate" href="https://github.com/ly-ccx/Peer-Agent/releases/tag/v9.9.9-nightly.1"/>
  </entry>
</feed>"#;
        assert_eq!(
            select_highest_preview_tag_from_atom(feed).as_deref(),
            Some("v0.2.0-rc.2")
        );
        assert_eq!(
            build_beta_manifest_url_from_atom(DEFAULT_BETA_MANIFEST_URL, "v0.2.0-rc.2").as_deref(),
            Some("https://github.com/ly-ccx/Peer-Agent/releases/download/v0.2.0-rc.2/beta.json")
        );
        assert_eq!(
            detached_signature_url(
                "https://github.com/ly-ccx/Peer-Agent/releases/download/v0.2.0-rc.2/beta.json"
            ),
            "https://github.com/ly-ccx/Peer-Agent/releases/download/v0.2.0-rc.2/beta.json.sig"
        );
        assert!(!is_valid_release_tag(""));
        assert!(!is_valid_release_tag("v0.2.0-rc.1/evil"));
        assert!(!is_valid_release_tag("v0.2.0-rc.1\\evil"));
        assert!(!is_valid_release_tag("v0.2.0..rc.1"));
        assert!(!is_valid_release_tag("v0.2.0-rc.1?a=b"));
        assert!(!is_valid_release_tag("v0.2.0-rc.1#frag"));

        // Feed with only formal stable tags returns None (not an error).
        let stable_only = r#"<feed><entry><link href="https://github.com/ly-ccx/Peer-Agent/releases/tag/v0.2.0"/></entry></feed>"#;
        assert_eq!(select_highest_preview_tag_from_atom(stable_only), None);
    }

    #[test]
    fn compiled_updater_public_key_resolution_prioritizes_env_and_fails_closed_when_empty() {
        let comments_only = "# comment\n\n  # another comment\n";
        assert_eq!(resolve_public_key_from_sources(None, comments_only), None);
        assert_eq!(
            resolve_public_key_from_sources(Some("   "), comments_only),
            None
        );
        assert_eq!(
            resolve_public_key_from_sources(
                None,
                "# header\n11qYAYKxCrfVS/7TyWQHOg7hcvPapiMlrwIaaPcHURo=\n"
            ),
            Some("11qYAYKxCrfVS/7TyWQHOg7hcvPapiMlrwIaaPcHURo=")
        );
        assert_eq!(
            resolve_public_key_from_sources(Some("  envKeyPreferred==  "), "fileKeyFallback==\n"),
            Some("envKeyPreferred==")
        );

        let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
        let cfg = UpdaterConfig::new("0.2.0-rc.1", "");
        let mut svc = UpdaterService::new(cfg).expect("init service");
        let err = rt
            .block_on(svc.check_for_updates())
            .expect_err("empty public key must fail closed");
        assert!(matches!(err, UpdaterError::Config(_)));
        assert_eq!(svc.snapshot().phase, UpdaterPhase::Error);
        assert!(!svc.snapshot().signature_verified);
    }

    #[test]
    fn compiled_defaults_load_pinned_ed25519_public_key_and_validate() {
        const PINNED_KEY: &str = "OuwIDBPSN7mNsh2hlUeFrrRIj/g3E+5dT+2VKkiLHc4=";
        assert_eq!(
            resolve_public_key_from_sources(None, EMBEDDED_UPDATER_PUBLIC_KEY_FILE),
            Some(PINNED_KEY)
        );

        let defaults = UpdaterConfig::from_compiled_defaults();
        if COMPILED_UPDATER_PUBLIC_KEY
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_none()
        {
            assert_eq!(defaults.public_key, PINNED_KEY);
        }

        let mut nsh_cfg = nsh_updater::Config::default();
        nsh_cfg.id = defaults.app_id.clone();
        nsh_cfg.version = defaults.current_version.clone();
        nsh_cfg.url = Some(defaults.stable_manifest_url.clone());
        nsh_cfg.public_key = Some(defaults.public_key.clone());
        nsh_cfg
            .validate()
            .expect("pinned Ed25519 verifying key must satisfy nsh_updater::Config::validate()");
    }
}

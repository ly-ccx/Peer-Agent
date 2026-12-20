//! Download stall watchdog, phase-locking guards, EMA transfer-rate tracker,
//! and hourly check scheduler (ported 1:1 from `update-download-stall.mjs`,
//! `updater-phase.mjs`, `update-progress-tracker.mjs`, and `update-check-schedule.mjs`).

#![forbid(unsafe_code)]

use std::time::{Duration, Instant};

/// Default no-progress stall threshold (`90s`, matching `update-download-stall.mjs`).
pub const DEFAULT_STALL_WINDOW: Duration = Duration::from_secs(90);

/// Default automatic update check cadence (`1h` — never short-interval background polling).
pub const DEFAULT_HOURLY_CHECK_INTERVAL: Duration = Duration::from_secs(3600);

/// Authoritative phase of the native `nsh-updater` state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum UpdaterPhase {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available,
    DownloadingDelta,
    FallbackFull,
    DownloadingFull,
    Verifying,
    Stalled,
    ReadyToRestart,
    Installing,
    Error,
}

impl UpdaterPhase {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Checking => "checking",
            Self::UpToDate => "up_to_date",
            Self::Available => "available",
            Self::DownloadingDelta => "downloading_delta",
            Self::FallbackFull => "fallback_full",
            Self::DownloadingFull => "downloading_full",
            Self::Verifying => "verifying",
            Self::Stalled => "stalled",
            Self::ReadyToRestart => "ready_to_restart",
            Self::Installing => "installing",
            Self::Error => "error",
        }
    }

    pub const fn is_downloading(self) -> bool {
        matches!(
            self,
            Self::DownloadingDelta | Self::FallbackFull | Self::DownloadingFull | Self::Verifying
        )
    }

    pub const fn is_ready_to_restart(self) -> bool {
        matches!(self, Self::ReadyToRestart)
    }

    /// Protected phases where concurrent/late update checks MUST NOT clobber state
    /// (matches `LOCKED_PHASES` in `updater-phase.mjs`).
    pub const fn is_locked(self) -> bool {
        matches!(
            self,
            Self::DownloadingDelta
                | Self::FallbackFull
                | Self::DownloadingFull
                | Self::Verifying
                | Self::ReadyToRestart
                | Self::Installing
        )
    }

    pub const fn stage_label(self, zh: bool) -> &'static str {
        match (self, zh) {
            (Self::Idle, true) => "待命",
            (Self::Idle, false) => "Idle",
            (Self::Checking, true) => "检查更新中",
            (Self::Checking, false) => "Checking for updates",
            (Self::UpToDate, true) => "已是最新版本",
            (Self::UpToDate, false) => "Up to date",
            (Self::Available, true) => "发现新版本",
            (Self::Available, false) => "Update available",
            (Self::DownloadingDelta, true) => "下载差分补丁",
            (Self::DownloadingDelta, false) => "Downloading delta",
            (Self::FallbackFull, true) => "回退整包下载",
            (Self::FallbackFull, false) => "Falling back to full package",
            (Self::DownloadingFull, true) => "下载整包中",
            (Self::DownloadingFull, false) => "Downloading full package",
            (Self::Verifying, true) => "验签与哈希校验中",
            (Self::Verifying, false) => "Verifying signature & SHA-256",
            (Self::Stalled, true) => "下载停滞 · 可重试",
            (Self::Stalled, false) => "Download stalled · Retry",
            (Self::ReadyToRestart, true) => "已验签就绪 · 待重启安装",
            (Self::ReadyToRestart, false) => "Verified & ready to restart",
            (Self::Installing, true) => "正在优雅关闭核心并安装",
            (Self::Installing, false) => "Stopping core & installing",
            (Self::Error, true) => "更新受阻",
            (Self::Error, false) => "Update error",
        }
    }
}

/// Phase-locking check guard (`updater-phase.mjs::shouldSkipUpdateCheck`).
pub const fn should_skip_update_check(phase: UpdaterPhase) -> bool {
    phase.is_locked()
}

/// Late progress guard (`updater-phase.mjs::shouldApplyDownloadProgress`).
pub const fn should_apply_download_progress(phase: UpdaterPhase) -> bool {
    !matches!(
        phase,
        UpdaterPhase::ReadyToRestart
            | UpdaterPhase::Installing
            | UpdaterPhase::Error
            | UpdaterPhase::Stalled
    )
}

/// Deterministic no-progress stall watchdog (`update-download-stall.mjs`).
/// Pure state with injectable timestamps so tests verify stalls without long waits.
#[derive(Debug, Clone)]
pub struct DownloadStallWatchdog {
    window: Duration,
    last_progress_at: Instant,
    stalled: bool,
    stopped: bool,
}

impl DownloadStallWatchdog {
    pub fn start_at(window: Duration, now: Instant) -> Self {
        Self {
            window,
            last_progress_at: now,
            stalled: false,
            stopped: false,
        }
    }

    pub fn window(&self) -> Duration {
        self.window
    }

    pub fn is_stalled(&self) -> bool {
        self.stalled
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped
    }

    /// Resets the inactivity timer when real payload bytes arrive.
    pub fn notify_progress_at(&mut self, now: Instant) {
        if self.stopped || self.stalled {
            return;
        }
        self.last_progress_at = now;
    }

    /// Evaluates whether the stall window has elapsed without byte progress.
    /// Fires at most once, then stops monitoring until the caller initiates retry.
    pub fn evaluate_at(&mut self, now: Instant) -> bool {
        if self.stopped || self.stalled {
            return self.stalled;
        }
        if now.saturating_duration_since(self.last_progress_at) >= self.window {
            self.stalled = true;
            return true;
        }
        false
    }

    /// Remaining duration before stall triggers from `now`.
    pub fn remaining_at(&self, now: Instant) -> Duration {
        let elapsed = now.saturating_duration_since(self.last_progress_at);
        self.window.saturating_sub(elapsed)
    }

    pub fn stop(&mut self) {
        self.stopped = true;
    }
}

/// Tracks downloaded bytes, total size, percent, and smoothed transfer speed (MB/s).
#[derive(Debug, Clone)]
pub struct DownloadProgressTracker {
    transferred_bytes: u64,
    total_bytes: u64,
    last_sample_at: Instant,
    last_sample_bytes: u64,
    ema_bytes_per_sec: f64,
}

impl DownloadProgressTracker {
    pub fn start_at(total_bytes: u64, now: Instant) -> Self {
        Self {
            transferred_bytes: 0,
            total_bytes,
            last_sample_at: now,
            last_sample_bytes: 0,
            ema_bytes_per_sec: 0.0,
        }
    }

    pub fn update(&mut self, transferred_bytes: u64, total_bytes: Option<u64>, now: Instant) {
        self.transferred_bytes = transferred_bytes;
        if let Some(total) = total_bytes
            && total > 0
        {
            self.total_bytes = total;
        }
        let dt = now
            .saturating_duration_since(self.last_sample_at)
            .as_secs_f64();
        if dt >= 0.05 && transferred_bytes >= self.last_sample_bytes {
            let delta = (transferred_bytes - self.last_sample_bytes) as f64;
            let inst = delta / dt;
            self.ema_bytes_per_sec = if self.ema_bytes_per_sec <= 0.0 {
                inst
            } else {
                0.35 * inst + 0.65 * self.ema_bytes_per_sec
            };
            self.last_sample_at = now;
            self.last_sample_bytes = transferred_bytes;
        }
    }

    pub fn transferred_bytes(&self) -> u64 {
        self.transferred_bytes
    }

    pub fn total_bytes(&self) -> u64 {
        self.total_bytes
    }

    pub fn bytes_per_sec(&self) -> f64 {
        self.ema_bytes_per_sec
    }

    pub fn percent(&self) -> f32 {
        if self.total_bytes == 0 {
            return 0.0;
        }
        ((self.transferred_bytes as f64 / self.total_bytes as f64) * 100.0).clamp(0.0, 100.0) as f32
    }
}

/// Formats bytes as megabytes (`12.4 MB`).
pub fn format_mb(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    if mb >= 100.0 {
        format!("{mb:.0} MB")
    } else {
        format!("{mb:.1} MB")
    }
}

/// Formats transfer speed as megabytes per second (`4.8 MB/s`).
pub fn format_mb_per_sec(bytes_per_sec: f64) -> String {
    let mb_s = (bytes_per_sec / (1024.0 * 1024.0)).max(0.0);
    if mb_s >= 100.0 {
        format!("{mb_s:.0} MB/s")
    } else {
        format!("{mb_s:.1} MB/s")
    }
}

/// Hourly automatic update check scheduler (strictly honors `enabled` and phase lock).
#[derive(Debug, Clone)]
pub struct HourlyCheckScheduler {
    enabled: bool,
    interval: Duration,
    last_check_at: Option<Instant>,
}

impl HourlyCheckScheduler {
    pub fn new(enabled: bool, interval: Duration) -> Self {
        Self {
            enabled,
            interval: interval.max(Duration::from_secs(1)),
            last_check_at: None,
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn interval(&self) -> Duration {
        self.interval
    }

    /// Returns `true` iff automatic background checking is enabled, the updater is
    /// not in a locked phase, and at least `interval` has elapsed since the previous check.
    pub fn is_due(&self, now: Instant, phase: UpdaterPhase) -> bool {
        if !self.enabled || should_skip_update_check(phase) {
            return false;
        }
        match self.last_check_at {
            None => true,
            Some(prev) => now.saturating_duration_since(prev) >= self.interval,
        }
    }

    pub fn record_check(&mut self, now: Instant) {
        self.last_check_at = Some(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stall_watchdog_resets_on_progress_and_fires_once_on_timeout() {
        let t0 = Instant::now();
        let mut wd = DownloadStallWatchdog::start_at(Duration::from_secs(30), t0);
        assert!(!wd.evaluate_at(t0 + Duration::from_secs(20)));
        wd.notify_progress_at(t0 + Duration::from_secs(20));
        assert!(!wd.evaluate_at(t0 + Duration::from_secs(45)));
        assert!(wd.evaluate_at(t0 + Duration::from_secs(50)));
        assert!(wd.is_stalled());
        // Once stopped, never fires.
        let mut wd2 = DownloadStallWatchdog::start_at(Duration::from_secs(10), t0);
        wd2.stop();
        assert!(!wd2.evaluate_at(t0 + Duration::from_secs(100)));
    }

    #[test]
    fn phase_locking_blocks_checks_during_download_and_ready() {
        assert!(should_skip_update_check(UpdaterPhase::DownloadingDelta));
        assert!(should_skip_update_check(UpdaterPhase::DownloadingFull));
        assert!(should_skip_update_check(UpdaterPhase::ReadyToRestart));
        assert!(!should_skip_update_check(UpdaterPhase::Idle));
        assert!(!should_skip_update_check(UpdaterPhase::Available));
        assert!(!should_apply_download_progress(
            UpdaterPhase::ReadyToRestart
        ));
        assert!(!should_apply_download_progress(UpdaterPhase::Error));
        assert!(should_apply_download_progress(
            UpdaterPhase::DownloadingFull
        ));
    }

    #[test]
    fn hourly_scheduler_gates_disabled_locked_and_cooldown() {
        let t0 = Instant::now();
        let mut sched = HourlyCheckScheduler::new(true, DEFAULT_HOURLY_CHECK_INTERVAL);
        assert!(sched.is_due(t0, UpdaterPhase::Idle));
        sched.record_check(t0);
        assert!(!sched.is_due(t0 + Duration::from_secs(600), UpdaterPhase::Idle));
        assert!(sched.is_due(t0 + Duration::from_secs(3600), UpdaterPhase::Idle));
        assert!(!sched.is_due(
            t0 + Duration::from_secs(3600),
            UpdaterPhase::DownloadingFull
        ));
        sched.set_enabled(false);
        assert!(!sched.is_due(t0 + Duration::from_secs(7200), UpdaterPhase::Idle));
    }
}

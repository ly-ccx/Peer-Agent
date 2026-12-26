//! Comprehensive Wave 5 L1 + Loopback Updater + 10s Idle CPU + Real `peer-native --stdio`
//! E2E verification suite (ADR 166 §8.1 Wave 5 & §8.3, ADR 61, ADR 39):
//! - Tray 3-state arbitration (`Idle` / `Working` 4-frame loop / `NeedsYou` override),
//!   `reduce_motion` zero-timer invariant, and `screen_asleep` timer destruction
//! - Lazy `WindowKind::Popup` tray popover lifecycle: unmounted at start -> lazy mount ->
//!   cancel unload on reopen -> automatic unmount after expiry with 0 residual timers
//! - Isolated 10-second idle CPU benchmark (`idle_cpu_percent < 0.1%`, `active_tray_timers == 0`,
//!   `spurious_ticks == 0`)
//! - Native application menu (`MenuRole::*` + `recording_shortcut` suspension/restoration),
//!   Computer Use global emergency stop hotkey (`call_control` lane), strict-whitelist
//!   `peer://` deep links & malicious URI fail-closed rejection, dynamic macOS Dock icon + badge,
//!   cross-platform notifications (dedup/DND/click-through), and passive FDA probe + guide
//! - Real `127.0.0.1` HTTP loopback `nsh-updater = "=0.10.1"` suite:
//!   valid Ed25519 signed full update, tampered signature / wrong public key fail-closed reject,
//!   `zstd` delta patch apply + corrupted delta automatic full-package fallback,
//!   download stall watchdog trigger + HTTP `Range` resume recovery,
//!   ADR 61 `auto`/`beta`/`stable` full graduation matrix (`0.1.0-rc.55 -> 0.2.0-rc.1 -> 0.2.0`)
//! - Real `peer-native --stdio` in isolated `TempDir`: `install_and_restart` sends graceful
//!   `core.shutdown` and confirms daemon exit BEFORE swapping files + `call_control` emergency stop
//! - Linux `AppImageInstaller`: same-dir atomic replace, `0o755` permissions (`#[cfg(unix)]`),
//!   and 100% fail-closed rejection of symlink / directory / missing / relative / `..` paths
//! - Headless cross-OS (`Os::MacOs`, `Os::Windows`, `Os::Linux`) rendering of TrayPopover,
//!   Sidebar footer download progress ring, and Settings -> Updates + FDA drag guide.

#![forbid(unsafe_code)]

use std::{
    collections::HashMap,
    fs,
    io::{BufRead as _, BufReader, Read as _, Write as _},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use nsh_core::{
    desktop::MenuRole,
    geometry::{Bounds, Size, point, px, size},
    platform::{Appearance, Os},
    prelude::*,
};
use peer_desktop_nsh::{
    platform::{
        deeplink::{
            DeepLinkError, DeepLinkRoute, extract_deep_link_from_args, parse_peer_deep_link,
        },
        dock::{
            DOCK_ICON_DARK_PNG, DOCK_ICON_LIGHT_PNG, DockIconController, DockIconVariant,
            format_dock_badge,
        },
        hotkeys::{
            EmergencyStopHotkeyController, default_emergency_stop_accelerator,
            normalize_nsh_accelerator,
        },
        menu::{AppMenuSpec, build_application_menu},
        notifications::{
            NotificationCategory, NotificationCenter, NotificationDispatch, NotificationRequest,
            NotificationTarget, parse_host_notification_payload,
        },
        permissions::{PermissionState, probe_os_permissions, resolve_fda_drag_target},
    },
    rpc::{PeerRpcClient, SettingsSection, build_client_config, build_nsh_reverse_host_handler},
    state::{
        CapturePopoverMode, RuntimeSnapshot, ShellViewMode, apply_wave5_downloading_fixture,
        apply_wave5_verification_fixture,
    },
    ui::{
        shell::{ShellProps, peer_shell},
        sidebar_tools::updater_progress_ring_svg,
        theme::FrostTheme,
        tray::{
            TRAY_IDLE_SVG, TRAY_NEEDS_YOU_SVG, TRAY_POPOVER_UNLOAD_DELAY_MS, TRAY_POPOVER_WIDTH,
            TRAY_WORKING_SVGS, TrayController, TrayIconMode, TrayPopoverLifecycle,
            resolve_tray_popover_bounds,
        },
    },
    updater::{
        AppImageError, AppImageInstaller, HourlyCheckScheduler, InstallTarget, ResolvedFeedChannel,
        UpdateChannelPreference, UpdaterConfig, UpdaterError, UpdaterPhase, UpdaterService,
        compare_versions, is_newer_version, shutdown_peer_daemon_gracefully,
        validate_appimage_target,
    },
};
use serde_json::json;
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::TcpListener,
};

// RFC 8032 Section 7.1 standardized Ed25519 test vectors (valid keypair #1 + wrong keypair #2).
const TEST_ED25519_SECRET_B64: &str = "nWGxne/9WmC6hEr0kuwsxERJxWl7MmkZcDusAxyuf2A=";
const TEST_ED25519_PUBLIC_B64: &str = "11qYAYKxCrfVS/7TyWQHOg7hcvPapiMlrwIaaPcHURo=";
const WRONG_ED25519_PUBLIC_B64: &str = "PUAXw+hDiVqStwqnTRt+vJyYLM8uxJaMwM1V8Sr0Zgw=";

fn desktop_config(root: nsh_core::element::Root, os: Os) -> nsh_engine::EngineConfig {
    let mut config = nsh_engine::EngineConfig::new(root);
    config.environment.os = os;
    config.viewport = Size::new(px(1280.0), px(860.0));
    config
}

fn mark_executable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o755));
    }
    #[cfg(not(unix))]
    let _ = path;
}

fn build_synthetic_app_dir(
    parent: &Path,
    dir_name: &str,
    binary_payload: &[u8],
    asset: &[u8],
) -> PathBuf {
    let root = parent.join(dir_name);
    fs::create_dir_all(root.join("assets")).expect("create synthetic app assets");
    let exe = root.join("peer-app");
    fs::write(&exe, binary_payload).expect("write synthetic app executable");
    mark_executable(&exe);
    fs::write(root.join("assets/version.txt"), asset).expect("write synthetic asset");
    root
}

#[derive(Clone)]
enum RouteBody {
    Bytes(Vec<u8>),
    /// First `stall_attempts` requests send `prefix_bytes` then hang for `stall_delay`;
    /// subsequent requests support HTTP `Range: bytes=<offset>-` and serve the remainder cleanly.
    StallThenResume {
        full: Vec<u8>,
        prefix_bytes: usize,
        stall_delay: Duration,
        hits: Arc<AtomicUsize>,
    },
}

struct LoopbackServer {
    base_url: String,
    hits: Arc<Mutex<HashMap<String, usize>>>,
    handle: tokio::task::JoinHandle<()>,
}

impl LoopbackServer {
    async fn start(routes: HashMap<String, RouteBody>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback updater listener");
        let addr = listener.local_addr().expect("loopback local addr");
        let routes = Arc::new(routes);
        let hits: Arc<Mutex<HashMap<String, usize>>> = Arc::new(Mutex::new(HashMap::new()));
        let hits_srv = Arc::clone(&hits);

        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let routes = Arc::clone(&routes);
                let hits_req = Arc::clone(&hits_srv);
                tokio::spawn(async move {
                    let mut req_buf = vec![0u8; 4096];
                    let Ok(n) = stream.read(&mut req_buf).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    let req_text = String::from_utf8_lossy(&req_buf[..n]);
                    let first_line = req_text.lines().next().unwrap_or("");
                    let path = first_line.split_whitespace().nth(1).unwrap_or("/");
                    let range_start = req_text
                        .lines()
                        .find(|l| l.to_ascii_lowercase().starts_with("range:"))
                        .and_then(|l| l.split_once("bytes="))
                        .and_then(|(_, rest)| rest.split('-').next())
                        .and_then(|num| num.trim().parse::<usize>().ok());

                    if let Ok(mut map) = hits_req.lock() {
                        *map.entry(path.to_owned()).or_insert(0) += 1;
                    }

                    match routes.get(path).cloned() {
                        None => {
                            let _ = stream
                                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                                .await;
                        }
                        Some(RouteBody::Bytes(data)) => {
                            if let Some(offset) = range_start
                                && offset < data.len()
                            {
                                let slice = &data[offset..];
                                let header = format!(
                                    "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nConnection: close\r\n\r\n",
                                    slice.len(),
                                    offset,
                                    data.len() - 1,
                                    data.len()
                                );
                                let _ = stream.write_all(header.as_bytes()).await;
                                let _ = stream.write_all(slice).await;
                            } else {
                                let header = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    data.len()
                                );
                                let _ = stream.write_all(header.as_bytes()).await;
                                let _ = stream.write_all(&data).await;
                            }
                        }
                        Some(RouteBody::StallThenResume {
                            full,
                            prefix_bytes,
                            stall_delay,
                            hits,
                        }) => {
                            let attempt = hits.fetch_add(1, Ordering::SeqCst);
                            if attempt == 0 {
                                let prefix = prefix_bytes.min(full.len());
                                let header = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    full.len()
                                );
                                let _ = stream.write_all(header.as_bytes()).await;
                                let _ = stream.write_all(&full[..prefix]).await;
                                let _ = stream.flush().await;
                                // Intentionally stall without sending more bytes.
                                tokio::time::sleep(stall_delay).await;
                            } else if let Some(offset) = range_start
                                && offset < full.len()
                            {
                                let slice = &full[offset..];
                                let header = format!(
                                    "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nConnection: close\r\n\r\n",
                                    slice.len(),
                                    offset,
                                    full.len() - 1,
                                    full.len()
                                );
                                let _ = stream.write_all(header.as_bytes()).await;
                                let _ = stream.write_all(slice).await;
                            } else {
                                let header = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    full.len()
                                );
                                let _ = stream.write_all(header.as_bytes()).await;
                                let _ = stream.write_all(&full).await;
                            }
                        }
                    }
                    let _ = stream.shutdown().await;
                });
            }
        });

        Self {
            base_url: format!("http://{addr}"),
            hits,
            handle,
        }
    }

    fn hit_count(&self, path: &str) -> usize {
        self.hits
            .lock()
            .ok()
            .and_then(|m| m.get(path).copied())
            .unwrap_or(0)
    }
}

impl Drop for LoopbackServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

#[allow(clippy::too_many_arguments)]
fn signed_manifest_routes(
    prefix: &str,
    version: &str,
    platform_key: &str,
    asset_url: &str,
    asset_sha256: &str,
    asset_size: u64,
    delta_json: Option<serde_json::Value>,
    secret_b64: &str,
) -> (Vec<u8>, Vec<u8>) {
    let mut asset = json!({
        "url": asset_url,
        "sha256": asset_sha256,
        "size": asset_size,
    });
    if let Some(d) = delta_json {
        asset["deltas"] = json!([d]);
    }
    let manifest_json = json!({
        "id": "com.peeragent.desktop",
        "version": version,
        "notes": format!("Release {version} from {prefix}"),
        "platforms": {
            platform_key: asset
        }
    });
    let manifest_bytes = serde_json::to_vec(&manifest_json).expect("serialize manifest");
    let sig = nsh_updater::sign(secret_b64, &manifest_bytes).expect("sign manifest with Ed25519");
    (manifest_bytes, sig.into_bytes())
}

// ─────────────────────────────────────────────────────────────────────────────
// 1. System Tray 3-State Arbitration & Zero Idle Timers
// ─────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn tray_three_state_arbitration_zero_idle_timers_and_reduce_motion() {
    // All 6 embedded SVGs are self-contained and valid vector XML.
    assert!(TRAY_IDLE_SVG.contains("<svg"));
    assert!(TRAY_NEEDS_YOU_SVG.contains("<svg"));
    assert_ne!(TRAY_IDLE_SVG, TRAY_NEEDS_YOU_SVG);
    for (idx, frame_svg) in TRAY_WORKING_SVGS.iter().enumerate() {
        assert!(frame_svg.contains("<svg"), "working frame {idx} valid svg");
        assert_ne!(*frame_svg, TRAY_IDLE_SVG);
    }

    let ctrl = TrayController::new(Duration::from_millis(25));
    assert_eq!(ctrl.current_mode(), TrayIconMode::Idle);
    assert_eq!(ctrl.active_tray_timers(), 0);
    assert_eq!(ctrl.spawned_timer_tasks(), 0);

    // 1. Idle -> Working: starts 4-frame loop.
    let started = Instant::now();
    let frames_seen = Arc::new(Mutex::new(Vec::new()));
    let frames_cb = Arc::clone(&frames_seen);
    let mode = ctrl.apply_activity_with_tokio_driver(0, 2, false, false, move |idx, _| {
        if let Ok(mut guard) = frames_cb.lock() {
            guard.push((idx, started.elapsed()));
        }
    });
    assert_eq!(mode, TrayIconMode::Working);
    let scheduled = started.elapsed();
    tokio::task::yield_now().await;
    let first_turn = started.elapsed();
    assert_eq!(ctrl.active_tray_timers(), 1);
    let window = Duration::from_millis(160);
    tokio::time::sleep_until(tokio::time::Instant::from_std(started + window)).await;
    {
        let seen = frames_seen.lock().expect("lock frames");
        eprintln!(
            "tray scheduled={scheduled:?} first_turn={first_turn:?} elapsed={:?} frames={seen:?}",
            started.elapsed()
        );
        assert!(
            seen.len() >= 3 && seen[2].1 <= window,
            "expected >=3 working animation frames, got {:?}",
            *seen
        );
    }

    // 2. NeedsYou overrides Working and immediately destroys animation timer.
    let mode = ctrl.apply_activity_with_tokio_driver(1, 2, false, false, |_, _| {});
    assert_eq!(mode, TrayIconMode::NeedsYou);
    assert_eq!(ctrl.active_tray_timers(), 0);
    assert_eq!(ctrl.current_svg(), TRAY_NEEDS_YOU_SVG);
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(ctrl.spawned_timer_tasks(), 0);

    // 3. NeedsYou -> Idle: strictly 0 timers and 0 spurious ticks.
    let mode = ctrl.apply_activity_with_tokio_driver(0, 0, false, false, |_, _| {});
    assert_eq!(mode, TrayIconMode::Idle);
    assert_eq!(ctrl.active_tray_timers(), 0);
    assert_eq!(ctrl.current_svg(), TRAY_IDLE_SVG);
    assert_eq!(ctrl.spurious_ticks(), 0);

    // 4. reduce_motion == true with working > 0: static WorkingPaused frame 0, strictly 0 timers.
    let mode = ctrl.apply_activity_with_tokio_driver(0, 3, true, false, |_, _| {});
    assert_eq!(mode, TrayIconMode::WorkingPaused);
    assert_eq!(ctrl.active_tray_timers(), 0);
    assert_eq!(ctrl.spawned_timer_tasks(), 0);
    assert_eq!(ctrl.current_svg(), TRAY_WORKING_SVGS[0]);

    // 5. screen_asleep == true with working > 0: strictly 0 timers.
    let mode = ctrl.apply_activity_with_tokio_driver(0, 1, false, true, |_, _| {});
    assert_eq!(mode, TrayIconMode::WorkingPaused);
    assert_eq!(ctrl.active_tray_timers(), 0);
    assert_eq!(ctrl.spawned_timer_tasks(), 0);
}

// ─────────────────────────────────────────────────────────────────────────────
// 2. Lazy Tray Popover & 60-Second Hidden Auto-Unmount Reclamation
// ─────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn tray_popover_lazy_creation_cancel_on_reopen_and_auto_unmount() {
    // Production default MUST be exact 60 seconds (60_000ms).
    let prod = TrayPopoverLifecycle::default();
    assert_eq!(
        prod.unload_delay(),
        Duration::from_millis(TRAY_POPOVER_UNLOAD_DELAY_MS)
    );
    assert!(!prod.popover_view_mounted());
    assert_eq!(prod.active_unload_timers(), 0);

    // Bounds clamping across display work area.
    let work_area = Bounds::new(point(px(0.0), px(25.0)), size(px(1440.0), px(875.0)));
    let near_right_edge = Bounds::new(point(px(1410.0), px(0.0)), size(px(22.0), px(22.0)));
    let placed =
        resolve_tray_popover_bounds(Some(near_right_edge), work_area, TRAY_POPOVER_WIDTH, 380.0);
    assert!(placed.origin.x.0 + placed.size.width.0 <= 1440.0);
    assert!(placed.origin.y.0 >= 25.0);

    // Test lifecycle with injected 160ms unload delay for fast deterministic verification.
    let lifecycle = TrayPopoverLifecycle::new(Duration::from_millis(160));
    assert!(
        !lifecycle.popover_view_mounted(),
        "must stay unmounted before first click"
    );
    assert!(!lifecycle.is_visible());

    // First click lazily mounts and shows.
    let (visible, unload_gen) = lifecycle.on_tray_click(Some(near_right_edge));
    assert!(visible);
    assert!(unload_gen.is_none());
    assert!(lifecycle.popover_view_mounted());
    assert!(lifecycle.is_visible());

    // Hide starts one-shot unload timer; reopen before expiry cancels it cleanly.
    let unmounted_cb_hits = Arc::new(AtomicUsize::new(0));
    let cb1 = Arc::clone(&unmounted_cb_hits);
    lifecycle.hide_and_schedule_unload(move || {
        cb1.fetch_add(1, Ordering::SeqCst);
    });
    assert!(!lifecycle.is_visible());
    assert!(lifecycle.popover_view_mounted());
    assert_eq!(lifecycle.active_unload_timers(), 1);

    tokio::time::sleep(Duration::from_millis(50)).await;
    lifecycle.open(Some(near_right_edge));
    assert!(lifecycle.is_visible());
    assert!(lifecycle.popover_view_mounted());
    assert_eq!(lifecycle.active_unload_timers(), 0);

    // Wait past the original 160ms timer -> MUST NOT unmount because reopen cancelled it!
    tokio::time::sleep(Duration::from_millis(180)).await;
    assert!(lifecycle.popover_view_mounted());
    assert_eq!(lifecycle.unmount_count(), 0);
    assert_eq!(unmounted_cb_hits.load(Ordering::SeqCst), 0);

    // Hide again and let full delay elapse -> unmounts view tree & leaves 0 timers/tasks.
    let cb2 = Arc::clone(&unmounted_cb_hits);
    lifecycle.hide_and_schedule_unload(move || {
        cb2.fetch_add(1, Ordering::SeqCst);
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!lifecycle.popover_view_mounted());
    assert!(!lifecycle.is_visible());
    assert_eq!(lifecycle.unmount_count(), 1);
    assert_eq!(unmounted_cb_hits.load(Ordering::SeqCst), 1);
    assert_eq!(lifecycle.active_unload_timers(), 0);
    assert_eq!(lifecycle.active_unload_tasks(), 0);
}

// ─────────────────────────────────────────────────────────────────────────────
// 3. Isolated 10-Second Idle Soak & `< 0.1%` CPU Benchmark
// ─────────────────────────────────────────────────────────────────────────────

#[tokio::test(start_paused = true)]
async fn tray_clock_and_pending_unload_before_idle() {
    let ctrl = TrayController::new(Duration::from_millis(25));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    ctrl.apply_activity_with_tokio_driver(0, 1, false, false, move |frame, _| {
        tx.send(frame).unwrap()
    });
    tokio::task::yield_now().await;
    for expected in [1, 2, 3, 0] {
        tokio::time::advance(Duration::from_millis(26)).await;
        tokio::task::yield_now().await;
        assert_eq!(rx.try_recv(), Ok(expected));
    }
    ctrl.stop();
    let popover = TrayPopoverLifecycle::new(Duration::from_millis(30));
    popover.open(None);
    popover.hide_and_schedule_unload(|| panic!("cancelled generation unmounted"));
    assert_eq!(popover.active_unload_tasks(), 1);
    popover.open(None);
    popover.hide_and_schedule_unload(|| {});
    tokio::task::yield_now().await;
    assert_eq!(popover.active_unload_tasks(), 1);
    assert!(popover.popover_view_mounted());
    tokio::time::advance(Duration::from_millis(31)).await;
    tokio::task::yield_now().await;
    assert_eq!(popover.unmount_count(), 1);
    assert_eq!(popover.active_unload_tasks(), 0);
    assert_eq!(popover.active_unload_timers(), 0);
    assert_eq!(ctrl.spawned_timer_tasks(), 0);
    assert_eq!(ctrl.frame_ticks(), 4);
}

#[cfg(target_os = "macos")]
fn sample_pid_cpu_seconds(pid: u32) -> Result<f64, String> {
    use libproc::libproc::pid_rusage::{RUsageInfoV0, pidrusage};
    // proc_pid_rusage reports Mach absolute ticks, not nanoseconds. Resolve
    // their frequency once before calibration, outside the idle window.
    static HZ: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    let hz = *HZ.get_or_init(|| {
        let out = Command::new("/usr/sbin/sysctl")
            .args(["-n", "hw.tbfrequency"])
            .output()
            .expect("read Mach timebase frequency");
        assert!(out.status.success(), "timebase unavailable: {out:?}");
        let frequency = std::str::from_utf8(&out.stdout)
            .expect("timebase encoding")
            .trim()
            .parse::<u64>()
            .expect("timebase frequency");
        assert!(frequency > 0, "invalid Mach timebase");
        frequency
    });
    let r = pidrusage::<RUsageInfoV0>(pid.try_into().expect("child pid"))
        .map_err(|reason| format!("proc_pid_rusage failed for idle child: {reason}"))?;
    eprintln!(
        "child cpu ticks hz={hz} user={} system={}",
        r.ri_user_time, r.ri_system_time
    );
    let ticks = r
        .ri_user_time
        .checked_add(r.ri_system_time)
        .ok_or("CPU counter overflow")?;
    Ok(ticks as f64 / hz as f64)
}

#[cfg(target_os = "linux")]
fn sample_pid_cpu_seconds(pid: u32) -> Option<f64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after_comm = stat.rsplit_once(')')?.1;
    let fields: Vec<&str> = after_comm.split_whitespace().collect();
    // After ')': index 0 is state (field 3), so utime (field 14) = index 11, stime (field 15) = index 12.
    let utime: u64 = fields.get(11)?.parse().ok()?;
    let stime: u64 = fields.get(12)?.parse().ok()?;
    Some((utime + stime) as f64 / 100.0)
}

#[cfg(windows)]
fn sample_pid_cpu_seconds(pid: u32) -> Option<f64> {
    let out = Command::new("powershell")
        .args([
            "-NoLogo",
            "-NonInteractive",
            "-NoProfile",
            "-Command",
            &format!(
                "[Console]::Out.WriteLine((Get-Process -Id {pid}).TotalProcessorTime.TotalSeconds.ToString([System.Globalization.CultureInfo]::InvariantCulture))"
            ),
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .and_then(|s| s.replace(',', ".").parse::<f64>().ok())
}

struct IdleChild(std::process::Child);

impl IdleChild {
    fn sample(&mut self) -> f64 {
        assert!(
            self.0.try_wait().expect("check idle child").is_none(),
            "idle child exited before CPU sample"
        );
        #[cfg(target_os = "macos")]
        let seconds = sample_pid_cpu_seconds(self.0.id()).expect("idle child CPU sampling error");
        #[cfg(not(target_os = "macos"))]
        let seconds = sample_pid_cpu_seconds(self.0.id()).expect("missing idle child CPU sample");
        assert!(seconds.is_finite() && seconds >= 0.0, "invalid CPU sample");
        seconds
    }
}

impl Drop for IdleChild {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[tokio::test]
async fn idle_ten_second_zero_timer_and_sub_0_1_percent_cpu_benchmark() {
    if std::env::var_os("PEER_WAVE5_IDLE_SOAK_CHILD").is_some() {
        // Calibrate against this exact child before starting any idle timers.
        println!("CPU_CALIBRATION");
        std::io::stdout().flush().unwrap();
        let mut start = [0];
        std::io::stdin().read_exact(&mut start).unwrap();
        assert_eq!(start, [1]);
        let busy = Instant::now();
        while busy.elapsed() < Duration::from_millis(120) {
            std::hint::spin_loop();
        }
        println!("CPU_CALIBRATED");
        std::io::stdout().flush().unwrap();
        // Isolated child process: warm Working -> Idle + Popover Open -> Hide -> Unmount,
        // then stay genuinely idle for 10.6 seconds with zero background polling.
        let tray = TrayController::new(Duration::from_millis(20));
        let _ = tray.apply_activity_with_tokio_driver(0, 1, false, false, |_, _| {});
        tokio::time::sleep(Duration::from_millis(50)).await;
        let _ = tray.apply_activity_with_tokio_driver(0, 0, false, false, |_, _| {});

        let popover = TrayPopoverLifecycle::new(Duration::from_millis(30));
        popover.open(None);
        let unloaded = Arc::new(tokio::sync::Notify::new());
        let signal = Arc::clone(&unloaded);
        popover.hide_and_schedule_unload(move || signal.notify_one());
        tokio::time::timeout(Duration::from_secs(2), unloaded.notified())
            .await
            .expect("popover did not unmount before READY");

        let sched = HourlyCheckScheduler::new(true, Duration::from_secs(3600));
        assert!(sched.is_enabled());
        assert_eq!(tray.active_tray_timers(), 0);
        assert_eq!(tray.spawned_timer_tasks(), 0);
        assert_eq!(popover.active_unload_timers(), 0);
        assert_eq!(popover.active_unload_tasks(), 0);
        assert!(!popover.popover_view_mounted());

        // Park a dedicated stdin-EOF waiter BEFORE signaling ready so zero threads spawn
        // and zero Tokio timers run while the parent measures 10s of genuine OS idle CPU,
        // even on slower Windows PowerShell sampling hosts.
        let (eof_tx, eof_rx) = tokio::sync::oneshot::channel::<()>();
        std::thread::spawn(move || {
            let mut buf = [0u8; 1];
            assert_eq!(std::io::stdin().read(&mut buf).unwrap(), 0, "expected EOF");
            let _ = eof_tx.send(());
        });
        tokio::time::sleep(Duration::from_millis(50)).await;

        let ticks_before = tray.frame_ticks();
        println!("IDLE_SOAK_READY");
        let _ = std::io::stdout().flush();
        eof_rx.await.expect("stdin waiter exited without EOF");

        let active_tray_timers = tray.active_tray_timers();
        let spurious_ticks = tray.spurious_ticks() + (tray.frame_ticks() - ticks_before);
        let active_unload_timers = popover.active_unload_timers();
        println!(
            "IDLE_SOAK_DONE active_tray_timers={active_tray_timers} active_unload_timers={active_unload_timers} spurious_ticks={spurious_ticks}"
        );
        let _ = std::io::stdout().flush();
        assert_eq!(active_tray_timers, 0);
        assert_eq!(active_unload_timers, 0);
        assert_eq!(spurious_ticks, 0);
        return;
    }

    // Parent: spawn this exact test in an isolated child process so sibling parallel tests
    // never contaminate the child's OS-measured CPU time.
    let exe = std::env::current_exe().expect("current test binary path");
    let child = Command::new(exe)
        .args([
            "--exact",
            "idle_ten_second_zero_timer_and_sub_0_1_percent_cpu_benchmark",
            "--nocapture",
        ])
        .env("PEER_WAVE5_IDLE_SOAK_CHILD", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn isolated 10s idle soak child");

    let mut child = IdleChild(child);
    let mut child_stdin = child.0.stdin.take().expect("take child stdin");
    let stdout = child.0.stdout.take().expect("take child stdout");
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    let mut calibration = None;
    let mut calibrated = false;
    let mut saw_ready = false;
    while reader.read_line(&mut line).unwrap_or(0) > 0 {
        if line.contains("CPU_CALIBRATION") {
            calibration = Some(child.sample());
            child_stdin.write_all(&[1]).unwrap();
        } else if line.contains("CPU_CALIBRATED") {
            let delta = child.sample() - calibration.take().expect("calibration start");
            assert!(
                delta > 0.0,
                "child CPU did not increase under load: {delta}"
            );
            calibrated = true;
        } else if line.contains("IDLE_SOAK_READY") {
            assert!(calibrated, "missing nonzero load control");
            saw_ready = true;
            break;
        }
        line.clear();
    }
    assert!(
        saw_ready,
        "isolated idle soak child must signal IDLE_SOAK_READY"
    );

    let cpu_before = child.sample();
    let wall_start = Instant::now();
    tokio::time::sleep(Duration::from_secs(10)).await;
    let wall_secs = wall_start.elapsed().as_secs_f64();
    let cpu_after = child.sample();
    // Release child stdin EOF only after both CPU samples succeed.
    drop(child_stdin);

    let mut rest = String::new();
    reader.read_to_string(&mut rest).unwrap();
    let status = child.0.wait().expect("wait idle soak child");
    assert!(
        status.success(),
        "isolated idle soak child exited with {status}"
    );
    assert!(
        rest.contains("active_unload_timers=0")
            && rest.contains("active_tray_timers=0")
            && rest.contains("spurious_ticks=0"),
        "child must report 0 timers and 0 spurious ticks, got: {rest}"
    );

    assert!(wall_secs >= 10.0, "idle window too short");
    assert!(cpu_after >= cpu_before, "CPU counter regressed");
    let cpu_delta_secs = cpu_after - cpu_before;
    let idle_cpu_percent = (cpu_delta_secs / wall_secs) * 100.0;
    println!(
        "[Wave5 10s Idle Benchmark] wall_secs={wall_secs:.2} cpu_delta_secs={cpu_delta_secs:.4} idle_cpu_percent={idle_cpu_percent:.4}% active_tray_timers=0 spurious_ticks=0"
    );
    assert!(
        idle_cpu_percent < 0.1,
        "10s idle CPU must be < 0.1%, measured {idle_cpu_percent:.4}%"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// 4. Native App Menu, Global Emergency Hotkey, Deep Links, Dock, Notifications & FDA
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn app_menu_builds_all_roles_and_suspends_custom_shortcuts_during_recording() {
    for os in [Os::MacOs, Os::Windows, Os::Linux] {
        let normal = AppMenuSpec {
            os,
            zh: true,
            recording_shortcut: false,
            shortcuts: Vec::new(),
        };
        let (_items, summary) = build_application_menu(&normal, Rc::new(|_| {}));
        for required_role in [
            MenuRole::About,
            MenuRole::Hide,
            MenuRole::Undo,
            MenuRole::Redo,
            MenuRole::Cut,
            MenuRole::Copy,
            MenuRole::Paste,
            MenuRole::SelectAll,
            MenuRole::Minimize,
            MenuRole::Zoom,
            MenuRole::Close,
            MenuRole::Quit,
            MenuRole::ToggleFullScreen,
        ] {
            assert!(
                summary.roles.contains(&required_role),
                "missing required MenuRole::{required_role:?} on {os:?}"
            );
        }
        assert!(!summary.suspended_for_recording);
        assert!(
            !summary.active_custom_shortcuts.is_empty(),
            "normal menu must bind custom shortcuts on {os:?}"
        );

        // Recording shortcut mode suspends ALL custom menu shortcuts cleanly.
        let recording = AppMenuSpec {
            recording_shortcut: true,
            ..normal.clone()
        };
        let (_items_rec, summary_rec) = build_application_menu(&recording, Rc::new(|_| {}));
        assert!(summary_rec.suspended_for_recording);
        assert!(
            summary_rec.active_custom_shortcuts.is_empty(),
            "custom menu shortcuts MUST be suspended during shortcut recording on {os:?}"
        );

        // Exiting recording mode immediately restores custom shortcuts.
        let (_items_restored, summary_restored) = build_application_menu(&normal, Rc::new(|_| {}));
        assert_eq!(
            summary_restored.active_custom_shortcuts.len(),
            summary.active_custom_shortcuts.len()
        );
    }
}

#[test]
fn emergency_stop_hotkey_lifecycle_and_default_accelerators() {
    assert_eq!(default_emergency_stop_accelerator(Os::MacOs), "cmd+shift+.");
    assert_eq!(
        default_emergency_stop_accelerator(Os::Windows),
        "ctrl+shift+."
    );
    assert_eq!(
        default_emergency_stop_accelerator(Os::Linux),
        "ctrl+shift+."
    );
    assert_eq!(
        normalize_nsh_accelerator("CmdOrCtrl+Shift+.", true),
        Ok("cmd+shift+.".to_owned())
    );
    assert_eq!(
        normalize_nsh_accelerator("CmdOrCtrl+Shift+.", false),
        Ok("ctrl+shift+.".to_owned())
    );

    let ctrl = EmergencyStopHotkeyController::new();
    // Disabled Computer Use + 0 active controlled tasks -> MUST NOT register.
    assert_eq!(
        ctrl.sync_registration(Os::MacOs, false, 0, "CmdOrCtrl+Shift+.", false, || {}),
        Ok(false)
    );
    assert!(!ctrl.is_registered());

    // Enabled -> registers cleanly.
    assert_eq!(
        ctrl.sync_registration(Os::MacOs, true, 0, "CmdOrCtrl+Shift+.", false, || {}),
        Ok(true)
    );
    assert!(ctrl.is_registered());
    assert_eq!(
        ctrl.registered_accelerator().as_deref(),
        Some("cmd+shift+.")
    );

    // Simulated trigger updates status & invokes callback.
    let fired = Arc::new(AtomicUsize::new(0));
    let fired_cb = Arc::clone(&fired);
    ctrl.simulate_trigger(move || {
        fired_cb.fetch_add(1, Ordering::SeqCst);
    });
    assert_eq!(fired.load(Ordering::SeqCst), 1);
    assert_eq!(ctrl.trigger_count(), 1);
    assert!(ctrl.last_status_message().is_some());

    // Disabled -> cleanly unregisters.
    assert_eq!(
        ctrl.sync_registration(Os::MacOs, false, 0, "CmdOrCtrl+Shift+.", false, || {}),
        Ok(false)
    );
    assert!(!ctrl.is_registered());
    assert_eq!(ctrl.lifecycle_counts(), (1, 1));
}

#[test]
fn peer_deep_link_strict_whitelist_and_malicious_uri_rejection() {
    assert_eq!(
        parse_peer_deep_link("peer://bot/ws-peer-core"),
        Ok(DeepLinkRoute::Bot {
            workspace_id: "ws-peer-core".to_owned(),
        })
    );
    assert_eq!(
        parse_peer_deep_link("peer://group/grp-v020-train"),
        Ok(DeepLinkRoute::Group {
            group_id: "grp-v020-train".to_owned(),
        })
    );
    assert_eq!(
        parse_peer_deep_link("peer://matter/matter-w5-1?workspace=ws-peer-core"),
        Ok(DeepLinkRoute::Matter {
            matter_id: "matter-w5-1".to_owned(),
            workspace_id: Some("ws-peer-core".to_owned()),
        })
    );
    // Wave 4 compatibility aliases preserved on peer://settings/*
    assert_eq!(
        parse_peer_deep_link("peer://settings/git"),
        Ok(DeepLinkRoute::Settings {
            section: SettingsSection::General,
            locate_git: true,
        })
    );
    assert_eq!(
        parse_peer_deep_link("peer://settings/model"),
        Ok(DeepLinkRoute::Settings {
            section: SettingsSection::Providers,
            locate_git: false,
        })
    );
    assert_eq!(
        parse_peer_deep_link("peer://settings/models"),
        Ok(DeepLinkRoute::Settings {
            section: SettingsSection::Providers,
            locate_git: false,
        })
    );
    assert_eq!(
        parse_peer_deep_link("peer://settings/updates"),
        Ok(DeepLinkRoute::Settings {
            section: SettingsSection::Updates,
            locate_git: false,
        })
    );
    assert_eq!(
        parse_peer_deep_link(
            "peer://oauth/callback?code=auth_98765&state=st_abc&session_id=oauth-1"
        ),
        Ok(DeepLinkRoute::OAuthCallback {
            code: "auth_98765".to_owned(),
            state: Some("st_abc".to_owned()),
            session_id: Some("oauth-1".to_owned()),
        })
    );

    // Single-instance arg extraction picks valid peer:// link.
    let extracted =
        extract_deep_link_from_args(&["--focus".to_owned(), "peer://bot/ws-alpha".to_owned()]);
    assert_eq!(
        extracted,
        Some(Ok(DeepLinkRoute::Bot {
            workspace_id: "ws-alpha".to_owned(),
        }))
    );

    // Malicious / invalid URIs MUST fail closed.
    let rejected_cases = [
        ("", DeepLinkError::Empty),
        (
            "https://evil.example/bot/ws-1",
            DeepLinkError::InvalidScheme,
        ),
        ("javascript:alert(1)", DeepLinkError::InvalidScheme),
        ("file:///etc/passwd", DeepLinkError::InvalidScheme),
        ("peer://bot/../etc/passwd", DeepLinkError::PathTraversal),
        ("peer://bot/%2e%2e/secret", DeepLinkError::PathTraversal),
        ("peer://bot/ws%2fescape", DeepLinkError::ForbiddenCharacters),
        ("peer://bot/ws\\escape", DeepLinkError::ForbiddenCharacters),
        (
            "peer://bot/ws-1\nHeader: inject",
            DeepLinkError::ForbiddenCharacters,
        ),
        (
            "peer://exec/rm-rf",
            DeepLinkError::UnknownRoute("exec".to_owned()),
        ),
        (
            "peer://oauth/callback?state=only-state",
            DeepLinkError::MissingOAuthCode,
        ),
    ];
    for (uri, expected_err) in rejected_cases {
        assert_eq!(
            parse_peer_deep_link(uri),
            Err(expected_err),
            "malicious URI {uri:?} must fail closed"
        );
    }
    let oversized = format!("peer://bot/{}", "a".repeat(2500));
    assert_eq!(
        parse_peer_deep_link(&oversized),
        Err(DeepLinkError::TooLong)
    );
}

#[test]
fn dock_icon_dynamic_appearance_badge_notifications_and_passive_fda() {
    // 1. Dynamic macOS Dock light/dark PNGs + badge sync
    assert_ne!(DOCK_ICON_LIGHT_PNG, DOCK_ICON_DARK_PNG);
    let mut dock = DockIconController::new();
    assert!(dock.sync_appearance(Appearance::Light, true));
    assert_eq!(dock.current_variant(), Some(DockIconVariant::Light));
    assert!(dock.sync_appearance(Appearance::Dark, true));
    assert_eq!(dock.current_variant(), Some(DockIconVariant::Dark));
    assert!(dock.sync_badge(4, true));
    assert_eq!(format_dock_badge(4), "4");
    assert!(dock.sync_badge(0, true));
    assert_eq!(format_dock_badge(0), "");

    // 2. Notifications dedup + DND + click-through routing + host RPC payload parsing
    let mut center = NotificationCenter::new().with_dedup_window(Duration::from_secs(30));
    let t0 = Instant::now();
    let parsed = parse_host_notification_payload(&json!({
        "id": "notif-bot-42",
        "category": "needs_you",
        "title": "Peer Core 需要你拍板",
        "body": "请审阅 Wave 5 交付清单",
        "workspaceId": "ws-peer-core",
        "matterId": "matter-w5-1"
    }))
    .expect("parse host.notification.show payload");
    assert_eq!(
        center.notify_at(parsed.clone(), t0, true),
        NotificationDispatch::Delivered
    );
    assert_eq!(
        center.notify_at(parsed, t0 + Duration::from_secs(4), true),
        NotificationDispatch::SuppressedDuplicate
    );
    assert_eq!(
        center.resolve_click("notif-bot-42"),
        Some(NotificationTarget::Bot {
            workspace_id: "ws-peer-core".to_owned(),
            matter_id: Some("matter-w5-1".to_owned()),
        })
    );

    center.set_do_not_disturb(true);
    assert_eq!(
        center.notify_at(
            NotificationRequest::new(
                "task-done-1",
                NotificationCategory::TaskCompleted,
                "任务完成",
                "构建完成",
                NotificationTarget::MainWindow,
            ),
            t0 + Duration::from_secs(10),
            true,
        ),
        NotificationDispatch::SuppressedDnd
    );
    assert_eq!(
        center.notify_at(
            NotificationRequest::new(
                "estop-alert",
                NotificationCategory::EmergencyStop,
                "急停已触发",
                "已切断受控操作",
                NotificationTarget::Settings(SettingsSection::Rules),
            ),
            t0 + Duration::from_secs(11),
            true,
        ),
        NotificationDispatch::Delivered
    );

    // 3. Passive FDA probe (zero startup modal dialogs) & drag target bundle resolution
    let tmp_home = TempDir::new().expect("temp home");
    fs::create_dir_all(tmp_home.path().join("Library").join("Safari"))
        .expect("create mock safari dir");
    let snap = probe_os_permissions(
        "macos",
        Some(tmp_home.path()),
        Some(Path::new(
            "/Applications/Peer Agent.app/Contents/MacOS/peer-desktop-nsh",
        )),
        PermissionState::Granted,
        true,
    );
    assert!(
        !snap.prompted_os_dialog,
        "startup probe MUST NEVER fire OS modal prompts"
    );
    assert_eq!(snap.fda_state, PermissionState::Granted);
    let target = resolve_fda_drag_target(
        "macos",
        Some(Path::new(
            "/Applications/Peer Agent.app/Contents/MacOS/peer-desktop-nsh",
        )),
    );
    assert!(target.ok && target.is_packaged_app);
    assert_eq!(target.app_path, "/Applications/Peer Agent.app");
}

// ─────────────────────────────────────────────────────────────────────────────
// 5. `nsh-updater = "=0.10.1"` Loopback HTTP Full, Tampered Sig, Delta, Stall & ADR 61
// ─────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn updater_loopback_valid_ed25519_full_update_and_tampered_sig_rejection() {
    let tmp = TempDir::new().expect("updater temp dir");
    let v1_dir = build_synthetic_app_dir(tmp.path(), "installed", b"PEER_BIN_V1", b"0.2.0-rc.1");
    let v2_stage = TempDir::new().expect("v2 source temp");
    let v2_dir = build_synthetic_app_dir(
        v2_stage.path(),
        "installed",
        b"PEER_BIN_V2_SIGNED",
        b"0.2.0",
    );

    let mut v2_tar = Vec::new();
    let v2_sha = nsh_updater::delta::tree(&v2_dir, &mut v2_tar).expect("pack v2 tar");
    let platform_key = nsh_updater::platform();

    let (manifest_bytes, sig_bytes) = signed_manifest_routes(
        "stable",
        "0.2.0",
        &platform_key,
        "/assets/peer-0.2.0.tar",
        &v2_sha,
        v2_tar.len() as u64,
        None,
        TEST_ED25519_SECRET_B64,
    );

    let mut routes = HashMap::new();
    routes.insert(
        "/stable/latest.json".to_owned(),
        RouteBody::Bytes(manifest_bytes.clone()),
    );
    routes.insert(
        "/stable/latest.json.sig".to_owned(),
        RouteBody::Bytes(sig_bytes.clone()),
    );
    routes.insert(
        "/assets/peer-0.2.0.tar".to_owned(),
        RouteBody::Bytes(v2_tar.clone()),
    );
    // Tampered signature endpoint
    let mut bad_sig = sig_bytes.clone();
    bad_sig[0] = if bad_sig[0] == b'A' { b'B' } else { b'A' };
    routes.insert(
        "/tampered/latest.json".to_owned(),
        RouteBody::Bytes(manifest_bytes),
    );
    routes.insert(
        "/tampered/latest.json.sig".to_owned(),
        RouteBody::Bytes(bad_sig),
    );

    let srv = LoopbackServer::start(routes).await;

    // A. Valid Ed25519 signed full update + `auto_download == false` verified
    let mut cfg = UpdaterConfig::new("0.2.0-rc.1", TEST_ED25519_PUBLIC_B64);
    cfg.stable_manifest_url = format!("{}/stable/latest.json", srv.base_url);
    cfg.beta_manifest_url = format!("{}/beta/latest.json", srv.base_url);
    cfg.download_dir = tmp.path().join("downloads");
    let mut svc = UpdaterService::new(cfg).expect("init updater service");

    let snap = svc
        .check_for_updates()
        .await
        .expect("check signed manifest");
    assert_eq!(snap.phase, UpdaterPhase::Available);
    assert!(snap.signature_verified);
    assert!(!snap.auto_download);
    assert_eq!(snap.available_version.as_deref(), Some("0.2.0"));
    assert!(snap.graduated_to_stable);
    // Crucial ADR 61 guardrail: checking MUST NOT download the asset payload!
    assert_eq!(srv.hit_count("/assets/peer-0.2.0.tar"), 0);

    // Explicit user download + SHA-256 verification + install into isolated directory
    let mut phases_seen = Vec::new();
    let archive_path = svc
        .download_update(None, false, |s| phases_seen.push(s.phase))
        .await
        .expect("download verified full update");
    assert!(archive_path.is_file());
    assert_eq!(svc.snapshot().phase, UpdaterPhase::ReadyToRestart);
    assert!(phases_seen.contains(&UpdaterPhase::Verifying));
    assert_eq!(srv.hit_count("/assets/peer-0.2.0.tar"), 1);

    let outcome = svc
        .install_and_restart(
            || async { Ok(()) },
            InstallTarget::Directory {
                root: v1_dir.clone(),
                executable: v1_dir.join("peer-app"),
            },
        )
        .await
        .expect("install verified full update");
    assert!(outcome.daemon_shutdown_confirmed);
    assert_eq!(
        fs::read(v1_dir.join("peer-app")).expect("read updated bin"),
        b"PEER_BIN_V2_SIGNED"
    );

    // B. Tampered signature MUST fail closed
    let mut bad_cfg = UpdaterConfig::new("0.2.0-rc.1", TEST_ED25519_PUBLIC_B64);
    bad_cfg.stable_manifest_url = format!("{}/tampered/latest.json", srv.base_url);
    bad_cfg.beta_manifest_url = format!("{}/stable/latest.json", srv.base_url);
    bad_cfg.download_dir = tmp.path().join("dl-bad");
    let mut bad_svc = UpdaterService::new(bad_cfg).expect("init bad-sig service");
    let err = bad_svc
        .check_for_updates()
        .await
        .expect_err("tampered Ed25519 signature MUST be rejected fail-closed");
    assert!(matches!(err, UpdaterError::SignatureRejected(_)));
    assert!(!bad_svc.snapshot().signature_verified);

    // C. Wrong Ed25519 public key MUST fail closed
    let mut wrong_key_cfg = UpdaterConfig::new("0.2.0-rc.1", WRONG_ED25519_PUBLIC_B64);
    wrong_key_cfg.stable_manifest_url = format!("{}/stable/latest.json", srv.base_url);
    wrong_key_cfg.beta_manifest_url = format!("{}/stable/latest.json", srv.base_url);
    wrong_key_cfg.download_dir = tmp.path().join("dl-wrong-key");
    let mut wrong_key_svc = UpdaterService::new(wrong_key_cfg).expect("init wrong-key service");
    let err = wrong_key_svc
        .check_for_updates()
        .await
        .expect_err("wrong Ed25519 public key MUST reject manifest");
    assert!(matches!(err, UpdaterError::SignatureRejected(_)));
    assert!(!wrong_key_svc.snapshot().signature_verified);
}

#[tokio::test]
async fn updater_loopback_zstd_delta_apply_and_corrupted_delta_full_fallback() {
    let tmp = TempDir::new().expect("delta temp");
    // 160 KB shared body so zstd delta is dramatically smaller than full tar.
    let shared_v1: Vec<u8> = (0..40_000u32)
        .flat_map(|i| i.wrapping_mul(2654435761).to_le_bytes())
        .collect();
    let mut shared_v2 = shared_v1.clone();
    shared_v2[2048..2064].copy_from_slice(b"PEER_WAVE5_DELTA");

    let v1_dir_a = build_synthetic_app_dir(tmp.path(), "app-delta-ok", &shared_v1, b"v1");
    let v1_dir_b = build_synthetic_app_dir(tmp.path(), "app-delta-corrupt", &shared_v1, b"v1");
    let v2_src_tmp = TempDir::new().expect("v2 delta source");
    let v2_dir = build_synthetic_app_dir(v2_src_tmp.path(), "app-delta-ok", &shared_v2, b"v2");

    let mut base_tar = Vec::new();
    let base_sha = nsh_updater::delta::base(&v1_dir_a, &mut base_tar).expect("delta base");
    let mut result_tar = Vec::new();
    let result_sha = nsh_updater::delta::tree(&v2_dir, &mut result_tar).expect("delta result tar");
    let mut patch_bytes = Vec::new();
    nsh_updater::delta::make(&base_tar, &result_tar, &mut patch_bytes).expect("make zstd delta");
    assert!(
        patch_bytes.len() * 10 < result_tar.len(),
        "zstd delta ({} B) should be >10x smaller than full tar ({} B)",
        patch_bytes.len(),
        result_tar.len()
    );
    let patch_sha = nsh_updater::sha256(&patch_bytes);
    let platform_key = nsh_updater::platform();

    // Route 1: Valid zstd delta
    let (ok_manifest, ok_sig) = signed_manifest_routes(
        "delta-ok",
        "0.2.0",
        &platform_key,
        "/assets/full.tar",
        &result_sha,
        result_tar.len() as u64,
        Some(json!({
            "from": "0.2.0-rc.1",
            "base": base_sha,
            "url": "/assets/delta.zst",
            "sha256": patch_sha,
            "size": patch_bytes.len() as u64,
            "result": result_sha,
        })),
        TEST_ED25519_SECRET_B64,
    );

    // Route 2: Corrupted delta bytes (wrong hash / invalid zstd) -> MUST auto-fallback to full tar!
    let corrupt_patch = b"NOT_A_VALID_ZSTD_DELTA_PAYLOAD".to_vec();
    let (corrupt_manifest, corrupt_sig) = signed_manifest_routes(
        "delta-corrupt",
        "0.2.0",
        &platform_key,
        "/assets/full.tar",
        &result_sha,
        result_tar.len() as u64,
        Some(json!({
            "from": "0.2.0-rc.1",
            "base": base_sha,
            "url": "/assets/corrupt-delta.zst",
            "sha256": nsh_updater::sha256(&corrupt_patch),
            "size": corrupt_patch.len() as u64,
            "result": result_sha,
        })),
        TEST_ED25519_SECRET_B64,
    );

    let mut routes = HashMap::new();
    routes.insert("/ok/latest.json".to_owned(), RouteBody::Bytes(ok_manifest));
    routes.insert("/ok/latest.json.sig".to_owned(), RouteBody::Bytes(ok_sig));
    routes.insert(
        "/corrupt/latest.json".to_owned(),
        RouteBody::Bytes(corrupt_manifest),
    );
    routes.insert(
        "/corrupt/latest.json.sig".to_owned(),
        RouteBody::Bytes(corrupt_sig),
    );
    routes.insert(
        "/assets/delta.zst".to_owned(),
        RouteBody::Bytes(patch_bytes),
    );
    routes.insert(
        "/assets/corrupt-delta.zst".to_owned(),
        RouteBody::Bytes(corrupt_patch),
    );
    routes.insert("/assets/full.tar".to_owned(), RouteBody::Bytes(result_tar));

    let srv = LoopbackServer::start(routes).await;

    // Case A: Delta-first succeeds without touching full.tar!
    let mut cfg_ok = UpdaterConfig::new("0.2.0-rc.1", TEST_ED25519_PUBLIC_B64);
    cfg_ok.stable_manifest_url = format!("{}/ok/latest.json", srv.base_url);
    cfg_ok.download_dir = tmp.path().join("dl-ok");
    let mut svc_ok = UpdaterService::new(cfg_ok).expect("delta-ok updater");
    svc_ok.check_for_updates().await.expect("check delta-ok");
    let patched_archive = svc_ok
        .download_update(Some(&v1_dir_a), false, |_| {})
        .await
        .expect("apply zstd delta");
    assert!(patched_archive.is_file());
    assert!(svc_ok.snapshot().used_delta);
    assert!(!svc_ok.snapshot().fell_back_to_full);
    assert_eq!(srv.hit_count("/assets/delta.zst"), 1);
    assert_eq!(srv.hit_count("/assets/full.tar"), 0);

    // Install patched tar and verify updated bytes
    let outcome = svc_ok
        .install_and_restart(
            || async { Ok(()) },
            InstallTarget::Directory {
                root: v1_dir_a.clone(),
                executable: v1_dir_a.join("peer-app"),
            },
        )
        .await
        .expect("install patched tar");
    assert!(outcome.daemon_shutdown_confirmed);
    assert_eq!(
        &fs::read(v1_dir_a.join("peer-app")).expect("read patched bin")[2048..2064],
        b"PEER_WAVE5_DELTA"
    );

    // Case B: Corrupted delta automatically falls back to full.tar and reaches ReadyToRestart!
    let mut cfg_fb = UpdaterConfig::new("0.2.0-rc.1", TEST_ED25519_PUBLIC_B64);
    cfg_fb.stable_manifest_url = format!("{}/corrupt/latest.json", srv.base_url);
    cfg_fb.download_dir = tmp.path().join("dl-fb");
    let mut svc_fb = UpdaterService::new(cfg_fb).expect("delta-corrupt updater");
    svc_fb
        .check_for_updates()
        .await
        .expect("check delta-corrupt");
    let mut seen_phases = Vec::new();
    let full_archive = svc_fb
        .download_update(Some(&v1_dir_b), false, |s| seen_phases.push(s.phase))
        .await
        .expect("corrupted delta must auto-fallback to full archive");
    assert!(full_archive.is_file());
    assert!(seen_phases.contains(&UpdaterPhase::FallbackFull));
    assert!(svc_fb.snapshot().fell_back_to_full);
    assert!(!svc_fb.snapshot().used_delta);
    assert_eq!(svc_fb.snapshot().phase, UpdaterPhase::ReadyToRestart);
    assert_eq!(srv.hit_count("/assets/corrupt-delta.zst"), 1);
    assert_eq!(srv.hit_count("/assets/full.tar"), 1);
}

#[tokio::test]
async fn updater_loopback_stall_watchdog_triggers_and_recovers_via_range_resume() {
    let tmp = TempDir::new().expect("stall temp");
    let payload = vec![0x5Au8; 65_536];
    let payload_sha = nsh_updater::sha256(&payload);
    let platform_key = nsh_updater::platform();

    let (manifest, sig) = signed_manifest_routes(
        "stall",
        "0.2.0",
        &platform_key,
        "/assets/stalling.tar",
        &payload_sha,
        payload.len() as u64,
        None,
        TEST_ED25519_SECRET_B64,
    );

    let mut routes = HashMap::new();
    routes.insert("/stall/latest.json".to_owned(), RouteBody::Bytes(manifest));
    routes.insert("/stall/latest.json.sig".to_owned(), RouteBody::Bytes(sig));
    routes.insert(
        "/assets/stalling.tar".to_owned(),
        RouteBody::StallThenResume {
            full: payload.clone(),
            prefix_bytes: 16_384,
            stall_delay: Duration::from_secs(3),
            hits: Arc::new(AtomicUsize::new(0)),
        },
    );
    let srv = LoopbackServer::start(routes).await;

    let mut cfg = UpdaterConfig::new("0.2.0-rc.1", TEST_ED25519_PUBLIC_B64);
    cfg.stable_manifest_url = format!("{}/stall/latest.json", srv.base_url);
    cfg.stall_timeout = Duration::from_millis(220);
    cfg.download_dir = tmp.path().join("dl-stall");

    let mut svc = UpdaterService::new(cfg).expect("stall updater");
    svc.check_for_updates().await.expect("check stall feed");

    // Attempt 1 stalls mid-stream -> honest UpdaterPhase::Stalled preserving partial bytes!
    let err = svc
        .download_update(None, true, |_| {})
        .await
        .expect_err("first stalled transfer must trigger stall watchdog");
    assert!(matches!(err, UpdaterError::Stalled(_)));
    assert_eq!(svc.snapshot().phase, UpdaterPhase::Stalled);
    assert!(
        svc.snapshot().downloaded_bytes >= 16_384,
        "partial progress must be reported before stall"
    );

    // Attempt 2 resumes via HTTP Range 206 and finishes cleanly!
    let archive = svc
        .download_update(None, true, |_| {})
        .await
        .expect("retry must resume via Range and complete");
    assert_eq!(svc.snapshot().phase, UpdaterPhase::ReadyToRestart);
    assert_eq!(fs::read(&archive).expect("read resumed archive"), payload);
}

#[tokio::test]
async fn updater_loopback_adr61_full_graduation_matrix() {
    let tmp = TempDir::new().expect("adr61 temp");
    let platform_key = nsh_updater::platform();
    let dummy_tar = b"ADR61_DUMMY_PAYLOAD".to_vec();
    let dummy_sha = nsh_updater::sha256(&dummy_tar);

    let (stable_009_m, stable_009_s) = signed_manifest_routes(
        "stable-0.0.9",
        "0.0.9",
        &platform_key,
        "/assets/pkg.tar",
        &dummy_sha,
        dummy_tar.len() as u64,
        None,
        TEST_ED25519_SECRET_B64,
    );
    let (beta_020_rc1_m, beta_020_rc1_s) = signed_manifest_routes(
        "beta-0.2.0-rc.1",
        "0.2.0-rc.1",
        &platform_key,
        "/assets/pkg.tar",
        &dummy_sha,
        dummy_tar.len() as u64,
        None,
        TEST_ED25519_SECRET_B64,
    );
    let (stable_020_m, stable_020_s) = signed_manifest_routes(
        "stable-0.2.0",
        "0.2.0",
        &platform_key,
        "/assets/pkg.tar",
        &dummy_sha,
        dummy_tar.len() as u64,
        None,
        TEST_ED25519_SECRET_B64,
    );
    let (beta_030_rc1_m, beta_030_rc1_s) = signed_manifest_routes(
        "beta-0.3.0-rc.1",
        "0.3.0-rc.1",
        &platform_key,
        "/assets/pkg.tar",
        &dummy_sha,
        dummy_tar.len() as u64,
        None,
        TEST_ED25519_SECRET_B64,
    );

    let mut routes = HashMap::new();
    routes.insert(
        "/stable-009/latest.json".to_owned(),
        RouteBody::Bytes(stable_009_m),
    );
    routes.insert(
        "/stable-009/latest.json.sig".to_owned(),
        RouteBody::Bytes(stable_009_s),
    );
    routes.insert(
        "/beta-020-rc1/latest.json".to_owned(),
        RouteBody::Bytes(beta_020_rc1_m),
    );
    routes.insert(
        "/beta-020-rc1/latest.json.sig".to_owned(),
        RouteBody::Bytes(beta_020_rc1_s),
    );
    routes.insert(
        "/stable-020/latest.json".to_owned(),
        RouteBody::Bytes(stable_020_m),
    );
    routes.insert(
        "/stable-020/latest.json.sig".to_owned(),
        RouteBody::Bytes(stable_020_s),
    );
    routes.insert(
        "/beta-030-rc1/latest.json".to_owned(),
        RouteBody::Bytes(beta_030_rc1_m),
    );
    routes.insert(
        "/beta-030-rc1/latest.json.sig".to_owned(),
        RouteBody::Bytes(beta_030_rc1_s),
    );
    routes.insert("/assets/pkg.tar".to_owned(), RouteBody::Bytes(dummy_tar));
    let srv = LoopbackServer::start(routes).await;

    // 1. 0.1.0-rc.55 (Auto) with stable=0.0.9 (older), beta=0.2.0-rc.1 -> updates to 0.2.0-rc.1 via beta
    let mut cfg1 = UpdaterConfig::new("0.1.0-rc.55", TEST_ED25519_PUBLIC_B64);
    cfg1.channel_preference = UpdateChannelPreference::Auto;
    cfg1.stable_manifest_url = format!("{}/stable-009/latest.json", srv.base_url);
    cfg1.beta_manifest_url = format!("{}/beta-020-rc1/latest.json", srv.base_url);
    cfg1.download_dir = tmp.path().join("m1");
    let mut svc1 = UpdaterService::new(cfg1).expect("svc1");
    let s1 = svc1.check_for_updates().await.expect("check s1");
    assert_eq!(s1.available_version.as_deref(), Some("0.2.0-rc.1"));
    assert_eq!(s1.resolved_channel, Some(ResolvedFeedChannel::Beta));
    assert!(!s1.graduated_to_stable);

    // 2. 0.2.0-rc.1 (Auto) with stable=0.2.0, beta=0.3.0-rc.1 -> GRADUATES one-way to stable 0.2.0!
    let mut cfg2 = UpdaterConfig::new("0.2.0-rc.1", TEST_ED25519_PUBLIC_B64);
    cfg2.channel_preference = UpdateChannelPreference::Auto;
    cfg2.stable_manifest_url = format!("{}/stable-020/latest.json", srv.base_url);
    cfg2.beta_manifest_url = format!("{}/beta-030-rc1/latest.json", srv.base_url);
    cfg2.download_dir = tmp.path().join("m2");
    let mut svc2 = UpdaterService::new(cfg2).expect("svc2");
    let s2 = svc2.check_for_updates().await.expect("check s2");
    assert_eq!(s2.available_version.as_deref(), Some("0.2.0"));
    assert_eq!(s2.resolved_channel, Some(ResolvedFeedChannel::Stable));
    assert!(s2.graduated_to_stable);

    // 3. 0.2.0 (Auto) with stable=0.2.0, beta=0.3.0-rc.1 -> STAYS ON STABLE (UpToDate, never re-enters beta!)
    let mut cfg3 = UpdaterConfig::new("0.2.0", TEST_ED25519_PUBLIC_B64);
    cfg3.channel_preference = UpdateChannelPreference::Auto;
    cfg3.stable_manifest_url = format!("{}/stable-020/latest.json", srv.base_url);
    cfg3.beta_manifest_url = format!("{}/beta-030-rc1/latest.json", srv.base_url);
    cfg3.download_dir = tmp.path().join("m3");
    let mut svc3 = UpdaterService::new(cfg3).expect("svc3");
    let s3 = svc3.check_for_updates().await.expect("check s3");
    assert_eq!(s3.phase, UpdaterPhase::UpToDate);
    assert!(s3.available_version.is_none());

    // 4. 0.2.0 (explicit Beta) -> receives 0.3.0-rc.1
    let mut cfg4 = UpdaterConfig::new("0.2.0", TEST_ED25519_PUBLIC_B64);
    cfg4.channel_preference = UpdateChannelPreference::Beta;
    cfg4.stable_manifest_url = format!("{}/stable-020/latest.json", srv.base_url);
    cfg4.beta_manifest_url = format!("{}/beta-030-rc1/latest.json", srv.base_url);
    cfg4.download_dir = tmp.path().join("m4");
    let mut svc4 = UpdaterService::new(cfg4).expect("svc4");
    let s4 = svc4.check_for_updates().await.expect("check s4");
    assert_eq!(s4.available_version.as_deref(), Some("0.3.0-rc.1"));
    assert_eq!(s4.resolved_channel, Some(ResolvedFeedChannel::Beta));

    // 5. Anti-downgrade guard: 0.2.0-rc.1 (Stable) with stable=0.0.9 -> UpToDate (never downgrades!)
    let mut cfg5 = UpdaterConfig::new("0.2.0-rc.1", TEST_ED25519_PUBLIC_B64);
    cfg5.channel_preference = UpdateChannelPreference::Stable;
    cfg5.stable_manifest_url = format!("{}/stable-009/latest.json", srv.base_url);
    cfg5.download_dir = tmp.path().join("m5");
    let mut svc5 = UpdaterService::new(cfg5).expect("svc5");
    let s5 = svc5.check_for_updates().await.expect("check s5");
    assert_eq!(s5.phase, UpdaterPhase::UpToDate);
    assert!(
        compare_versions("0.1.0-rc.55", "0.2.0-rc.1")
            .unwrap()
            .is_lt()
    );
    assert!(is_newer_version("0.2.0", "0.2.0-rc.1").unwrap());
}

#[tokio::test]
async fn updater_loopback_github_atom_beta_discovery_tag_binding_and_auto_graduation() {
    assert_eq!(
        peer_desktop_nsh::updater::DEFAULT_STABLE_MANIFEST_URL,
        "https://github.com/ly-ccx/Peer-Agent/releases/latest/download/latest.json"
    );
    assert_eq!(
        peer_desktop_nsh::updater::DEFAULT_BETA_MANIFEST_URL,
        "https://github.com/ly-ccx/Peer-Agent/releases.atom"
    );

    let tmp = TempDir::new().expect("tempdir");
    let platform = nsh_updater::platform();
    let dummy_tar = b"ATOM_BETA_PAYLOAD".to_vec();
    let dummy_sha = nsh_updater::sha256(&dummy_tar);

    let atom_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <title>Release notes from Peer-Agent</title>
  <entry>
    <id>tag:github.com,2008:Repository/1/v0.2.0</id>
    <link rel="alternate" type="text/html" href="https://github.com/ly-ccx/Peer-Agent/releases/tag/v0.2.0"/>
    <title>v0.2.0</title>
  </entry>
  <entry>
    <id>tag:github.com,2008:Repository/1/v0.2.0-rc.1</id>
    <link rel="alternate" type="text/html" href="https://github.com/ly-ccx/Peer-Agent/releases/tag/v0.2.0-rc.1"/>
    <title>v0.2.0-rc.1</title>
  </entry>
  <entry>
    <id>tag:github.com,2008:Repository/1/v0.2.0-rc.2</id>
    <link rel="alternate" type="text/html" href="https://github.com/ly-ccx/Peer-Agent/releases/tag/v0.2.0-rc.2"/>
    <title>v0.2.0-rc.2</title>
  </entry>
  <entry>
    <id>tag:github.com,2008:Repository/1/bad-traversal</id>
    <link rel="alternate" type="text/html" href="https://github.com/ly-ccx/Peer-Agent/releases/tag/v9.9.9-rc.1/../evil"/>
  </entry>
  <entry>
    <id>tag:github.com,2008:Repository/1/bad-query</id>
    <link rel="alternate" type="text/html" href="https://github.com/ly-ccx/Peer-Agent/releases/tag/v9.9.9-rc.2?injected=1"/>
  </entry>
  <entry>
    <id>tag:github.com,2008:Repository/1/non-preview</id>
    <link rel="alternate" type="text/html" href="https://github.com/ly-ccx/Peer-Agent/releases/tag/v9.9.9-nightly.1"/>
  </entry>
</feed>"#
        .as_bytes()
        .to_vec();

    let stable_only_atom = r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <entry>
    <link rel="alternate" type="text/html" href="https://github.com/ly-ccx/Peer-Agent/releases/tag/v0.2.0"/>
  </entry>
</feed>"#
        .as_bytes()
        .to_vec();

    let (beta_rc2_m, beta_rc2_s) = signed_manifest_routes(
        "atom-beta-rc2",
        "0.2.0-rc.2",
        &platform,
        "/assets/pkg.tar",
        &dummy_sha,
        dummy_tar.len() as u64,
        None,
        TEST_ED25519_SECRET_B64,
    );
    let (forged_rc9_m, forged_rc9_s) = signed_manifest_routes(
        "atom-forged-rc9",
        "0.2.0-rc.9",
        &platform,
        "/assets/pkg.tar",
        &dummy_sha,
        dummy_tar.len() as u64,
        None,
        TEST_ED25519_SECRET_B64,
    );
    let (stable_020_m, stable_020_s) = signed_manifest_routes(
        "stable-0.2.0",
        "0.2.0",
        &platform,
        "/assets/pkg.tar",
        &dummy_sha,
        dummy_tar.len() as u64,
        None,
        TEST_ED25519_SECRET_B64,
    );

    let mut routes = HashMap::new();
    routes.insert(
        "/releases.atom".to_owned(),
        RouteBody::Bytes(atom_xml.clone()),
    );
    routes.insert(
        "/releases/download/v0.2.0-rc.2/beta.json".to_owned(),
        RouteBody::Bytes(beta_rc2_m),
    );
    routes.insert(
        "/releases/download/v0.2.0-rc.2/beta.json.sig".to_owned(),
        RouteBody::Bytes(beta_rc2_s),
    );
    routes.insert(
        "/forged/releases.atom".to_owned(),
        RouteBody::Bytes(atom_xml),
    );
    routes.insert(
        "/forged/releases/download/v0.2.0-rc.2/beta.json".to_owned(),
        RouteBody::Bytes(forged_rc9_m),
    );
    routes.insert(
        "/forged/releases/download/v0.2.0-rc.2/beta.json.sig".to_owned(),
        RouteBody::Bytes(forged_rc9_s),
    );
    routes.insert(
        "/stable-only/releases.atom".to_owned(),
        RouteBody::Bytes(stable_only_atom),
    );
    routes.insert(
        "/releases/latest/download/latest.json".to_owned(),
        RouteBody::Bytes(stable_020_m),
    );
    routes.insert(
        "/releases/latest/download/latest.json.sig".to_owned(),
        RouteBody::Bytes(stable_020_s),
    );
    routes.insert("/assets/pkg.tar".to_owned(), RouteBody::Bytes(dummy_tar));
    let srv = LoopbackServer::start(routes).await;

    // Scenario A: Beta channel discovers v0.2.0-rc.2 from /releases.atom, fetches
    // /releases/download/v0.2.0-rc.2/beta.json + beta.json.sig (never latest.json.sig),
    // verifies Ed25519, and returns Available("0.2.0-rc.2") without downloading payloads.
    let mut cfg_a = UpdaterConfig::new("0.2.0-rc.1", TEST_ED25519_PUBLIC_B64);
    cfg_a.channel_preference = UpdateChannelPreference::Beta;
    cfg_a.beta_manifest_url = format!("{}/releases.atom", srv.base_url);
    cfg_a.download_dir = tmp.path().join("atom-a");
    let mut svc_a = UpdaterService::new(cfg_a).expect("svc_a");
    let snap_a = svc_a.check_for_updates().await.expect("check atom beta");
    assert_eq!(snap_a.phase, UpdaterPhase::Available);
    assert_eq!(snap_a.available_version.as_deref(), Some("0.2.0-rc.2"));
    assert_eq!(snap_a.resolved_channel, Some(ResolvedFeedChannel::Beta));
    assert!(snap_a.signature_verified);
    assert!(!snap_a.graduated_to_stable);
    assert!(!snap_a.auto_download);
    assert_eq!(srv.hit_count("/releases.atom"), 1);
    assert_eq!(srv.hit_count("/releases/download/v0.2.0-rc.2/beta.json"), 1);
    assert_eq!(
        srv.hit_count("/releases/download/v0.2.0-rc.2/beta.json.sig"),
        1
    );
    assert_eq!(
        srv.hit_count("/releases/download/v0.2.0-rc.2/latest.json.sig"),
        0,
        "beta.json MUST pair with beta.json.sig and NEVER latest.json.sig"
    );
    assert_eq!(
        srv.hit_count("/assets/pkg.tar"),
        0,
        "auto_download=false must not download asset during check"
    );

    // Scenario B: Fail-closed tag-version binding — Atom selects v0.2.0-rc.2, but signed
    // beta.json claims version 0.2.0-rc.9 -> MUST reject with UpdaterError::Manifest.
    let mut cfg_b = UpdaterConfig::new("0.2.0-rc.1", TEST_ED25519_PUBLIC_B64);
    cfg_b.channel_preference = UpdateChannelPreference::Beta;
    cfg_b.beta_manifest_url = format!("{}/forged/releases.atom", srv.base_url);
    cfg_b.download_dir = tmp.path().join("atom-b");
    let mut svc_b = UpdaterService::new(cfg_b).expect("svc_b");
    let err_b = svc_b
        .check_for_updates()
        .await
        .expect_err("tag/version mismatch MUST fail closed");
    assert!(
        matches!(err_b, UpdaterError::Manifest(_)),
        "expected UpdaterError::Manifest, got {err_b:?}"
    );
    assert_eq!(svc_b.snapshot().phase, UpdaterPhase::Error);
    assert!(!svc_b.snapshot().signature_verified);
    assert!(svc_b.snapshot().available_version.is_none());

    // Scenario C: Auto channel on 0.2.0-rc.1 with Stable latest.json (0.2.0) AND Beta
    // releases.atom (v0.2.0-rc.2) -> probes Stable first and graduates one-way to 0.2.0!
    let mut cfg_c = UpdaterConfig::new("0.2.0-rc.1", TEST_ED25519_PUBLIC_B64);
    cfg_c.channel_preference = UpdateChannelPreference::Auto;
    cfg_c.stable_manifest_url = format!("{}/releases/latest/download/latest.json", srv.base_url);
    cfg_c.beta_manifest_url = format!("{}/releases.atom", srv.base_url);
    cfg_c.download_dir = tmp.path().join("atom-c");
    let mut svc_c = UpdaterService::new(cfg_c).expect("svc_c");
    let snap_c = svc_c.check_for_updates().await.expect("check auto grad");
    assert_eq!(snap_c.phase, UpdaterPhase::Available);
    assert_eq!(snap_c.available_version.as_deref(), Some("0.2.0"));
    assert_eq!(snap_c.resolved_channel, Some(ResolvedFeedChannel::Stable));
    assert!(snap_c.graduated_to_stable);
    assert!(snap_c.signature_verified);
    // Stable succeeded on step 1, so /releases.atom hit count remains unchanged at 1.
    assert_eq!(srv.hit_count("/releases.atom"), 1);

    // Scenario D: Atom feed containing only formal releases (no preview tags) returns UpToDate.
    let mut cfg_d = UpdaterConfig::new("0.2.0-rc.1", TEST_ED25519_PUBLIC_B64);
    cfg_d.channel_preference = UpdateChannelPreference::Beta;
    cfg_d.beta_manifest_url = format!("{}/stable-only/releases.atom", srv.base_url);
    cfg_d.download_dir = tmp.path().join("atom-d");
    let mut svc_d = UpdaterService::new(cfg_d).expect("svc_d");
    let snap_d = svc_d
        .check_for_updates()
        .await
        .expect("stable-only atom should not error");
    assert_eq!(snap_d.phase, UpdaterPhase::UpToDate);
    assert!(snap_d.available_version.is_none());
}

// ─────────────────────────────────────────────────────────────────────────────
// 6. Real `peer-native --stdio` Isolated E2E: Graceful Shutdown Before Install + Control Estop
// ─────────────────────────────────────────────────────────────────────────────

fn resolve_peer_native_binary() -> Option<PathBuf> {
    std::env::var_os("PEER_CORE_BINARY_PATH")
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| {
            let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).parent()?.parent()?;
            let bin_name = if cfg!(windows) {
                "peer-native.exe"
            } else {
                "peer-native"
            };
            let debug_bin = repo_root.join("target/debug").join(bin_name);
            if debug_bin.is_file() {
                return Some(debug_bin);
            }
            let release_bin = repo_root.join("target/release").join(bin_name);
            release_bin.is_file().then_some(release_bin)
        })
}

#[tokio::test]
async fn real_peer_native_graceful_shutdown_before_install_and_control_estop() {
    let Some(binary_path) = resolve_peer_native_binary() else {
        eprintln!(
            "skipping real_peer_native_graceful_shutdown_before_install_and_control_estop: peer-native binary not built yet"
        );
        return;
    };

    let isolated = TempDir::new().expect("isolated peer-native data home");
    let handler = build_nsh_reverse_host_handler(|_| Ok(()), |_| {});
    let mut rpc_cfg = build_client_config(isolated.path().to_path_buf(), handler);
    rpc_cfg.binary_path = Some(binary_path);

    let client = PeerRpcClient::connect(rpc_cfg)
        .await
        .expect("connect to real isolated peer-native --stdio");

    // 1. Verify Computer Use emergency stop travels over high-priority `call_control` lane.
    let estop_resp = client
        .computer_use_emergency_stop()
        .await
        .expect("computerUse.emergencyStop via call_control against real peer-native");
    assert!(
        serde_json::json!(&estop_resp).is_object() || serde_json::json!(&estop_resp).is_boolean()
    );

    assert!(estop_resp.ok && estop_resp.elapsed_ms >= 0.0);

    // 2. Stage a verified loopback update and prove `install_and_restart` gracefully
    //    shuts down `peer-native` FIRST (confirming daemon exit) before swapping binaries.
    let app_tmp = TempDir::new().expect("app install temp");
    let installed_dir =
        build_synthetic_app_dir(app_tmp.path(), "peer-desktop", b"OLD_SHELL", b"0.2.0-rc.1");
    let v2_tmp = TempDir::new().expect("v2 source temp");
    let v2_dir = build_synthetic_app_dir(
        v2_tmp.path(),
        "peer-desktop",
        b"NEW_SHELL_AFTER_SHUTDOWN",
        b"0.2.0",
    );
    let mut v2_tar = Vec::new();
    let v2_sha = nsh_updater::delta::tree(&v2_dir, &mut v2_tar).expect("pack v2 tar");
    let platform_key = nsh_updater::platform();

    let (m_bytes, s_bytes) = signed_manifest_routes(
        "stable",
        "0.2.0",
        &platform_key,
        "/assets/v2.tar",
        &v2_sha,
        v2_tar.len() as u64,
        None,
        TEST_ED25519_SECRET_B64,
    );
    let mut routes = HashMap::new();
    routes.insert("/stable/latest.json".to_owned(), RouteBody::Bytes(m_bytes));
    routes.insert(
        "/stable/latest.json.sig".to_owned(),
        RouteBody::Bytes(s_bytes),
    );
    routes.insert("/assets/v2.tar".to_owned(), RouteBody::Bytes(v2_tar));
    let srv = LoopbackServer::start(routes).await;

    let mut upd_cfg = UpdaterConfig::new("0.2.0-rc.1", TEST_ED25519_PUBLIC_B64);
    upd_cfg.stable_manifest_url = format!("{}/stable/latest.json", srv.base_url);
    upd_cfg.download_dir = app_tmp.path().join("downloads");
    let mut svc = UpdaterService::new(upd_cfg).expect("init updater");
    svc.check_for_updates().await.expect("check");
    svc.download_update(None, true, |_| {})
        .await
        .expect("download");

    let shutdown_called_before_swap = Arc::new(AtomicUsize::new(0));
    let flag = Arc::clone(&shutdown_called_before_swap);
    let outcome = svc
        .install_and_restart(
            || async move {
                shutdown_peer_daemon_gracefully(&client, Duration::from_secs(10)).await?;
                assert!(
                    peer_core_rpc::daemon::read_daemon_descriptor(isolated.path())
                        .unwrap()
                        .is_none()
                );
                flag.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
            InstallTarget::Directory {
                root: installed_dir.clone(),
                executable: installed_dir.join("peer-app"),
            },
        )
        .await
        .expect("graceful peer-native shutdown + atomic install");

    assert_eq!(shutdown_called_before_swap.load(Ordering::SeqCst), 1);
    assert!(outcome.daemon_shutdown_confirmed);
    assert_eq!(
        fs::read(installed_dir.join("peer-app")).expect("read replaced binary"),
        b"NEW_SHELL_AFTER_SHUTDOWN"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// 7. Linux `AppImageInstaller` Atomic Replace & Fail-Closed Security Guards
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn appimage_installer_atomic_replace_permissions_and_fail_closed_security() {
    let dir = TempDir::new().expect("appimage temp dir");
    let target = dir.path().join("PeerAgent-0.2.0-x86_64.AppImage");
    fs::write(&target, b"OLD_APPIMAGE_BYTES").expect("write initial appimage");

    let verified_src = dir.path().join("verified-update.AppImage");
    fs::write(&verified_src, b"VERIFIED_ELF_APPIMAGE_V020").expect("write verified source");

    let installer = AppImageInstaller::new(target.clone()).expect("validate regular AppImage");
    let receipt = installer
        .install_verified_file(&verified_src)
        .expect("atomic same-dir rename");
    assert_eq!(receipt.installed_path, target);
    assert_eq!(receipt.restart_executable, target);
    assert_eq!(
        fs::read(&target).expect("read replaced AppImage"),
        b"VERIFIED_ELF_APPIMAGE_V020"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(&target).expect("stat").permissions().mode() & 0o777;
        assert_eq!(
            mode, 0o755,
            "AppImage must retain 0o755 executable permissions"
        );
        assert!(receipt.executable_mode_set);
    }

    // Fail-closed rejections: relative path, `..` traversal (both POSIX-style and native absolute),
    // directory, non-existent, symlink.
    assert!(matches!(
        validate_appimage_target(Path::new("PeerAgent.AppImage")),
        Err(AppImageError::RelativePath(_))
    ));
    assert!(matches!(
        validate_appimage_target(Path::new("relative/PeerAgent.AppImage")),
        Err(AppImageError::RelativePath(_))
    ));
    assert!(matches!(
        validate_appimage_target(Path::new("/tmp/foo/../PeerAgent.AppImage")),
        Err(AppImageError::TraversalComponent(_))
    ));
    assert!(matches!(
        validate_appimage_target(&dir.path().join("..").join("escape.AppImage")),
        Err(AppImageError::TraversalComponent(_))
    ));
    assert!(matches!(
        validate_appimage_target(dir.path()),
        Err(AppImageError::NotRegularFile(_))
    ));
    assert!(matches!(
        validate_appimage_target(&dir.path().join("does-not-exist.AppImage")),
        Err(AppImageError::NotFound(_))
    ));

    #[cfg(unix)]
    {
        let link = dir.path().join("symlink.AppImage");
        std::os::unix::fs::symlink(&target, &link).expect("create symlink");
        assert!(matches!(
            validate_appimage_target(&link),
            Err(AppImageError::SymlinkRejected(_))
        ));
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 8. Cross-OS Headless Rendering: TrayPopover, Sidebar Ring & Settings Updates + FDA
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn headless_wave5_tray_popover_sidebar_ring_and_updates_fda_across_three_oses() {
    // Verify SVG ring generator produces valid neutral vector markup across Paper & Obsidian.
    let ring_paper =
        updater_progress_ring_svg(68.5, FrostTheme::Paper, UpdaterPhase::DownloadingDelta);
    let ring_obs =
        updater_progress_ring_svg(100.0, FrostTheme::Obsidian, UpdaterPhase::ReadyToRestart);
    assert!(ring_paper.contains("<svg") && ring_paper.contains("stroke-dasharray"));
    assert!(ring_obs.contains("<svg") && ring_obs.contains("stroke-dasharray"));

    #[component]
    fn Wave5TrayShellRoot() -> impl IntoElement {
        let mut snap = RuntimeSnapshot {
            connected: true,
            generation: 5,
            server_version: "0.2.0-rc.1".to_owned(),
            daemon_pid: 5500,
            locale: "zh-CN".to_owned(),
            ready: true,
            ..RuntimeSnapshot::default()
        };
        apply_wave5_downloading_fixture(&mut snap);
        peer_shell(ShellProps {
            initial_theme: FrostTheme::Paper,
            initial_snapshot: Some(snap),
            initial_view_mode: ShellViewMode::Main,
            initial_work_panel_open: true,
            initial_capture_popover: CapturePopoverMode::TrayPopover,
            subscribe_bridge: false,
            ..ShellProps::default()
        })
    }

    #[component]
    fn Wave5UpdatesFdaRoot() -> impl IntoElement {
        let mut snap = RuntimeSnapshot {
            connected: true,
            generation: 5,
            server_version: "0.2.0-rc.1".to_owned(),
            daemon_pid: 5500,
            locale: "zh-CN".to_owned(),
            ready: true,
            ..RuntimeSnapshot::default()
        };
        apply_wave5_verification_fixture(&mut snap);
        peer_shell(ShellProps {
            initial_theme: FrostTheme::Obsidian,
            initial_snapshot: Some(snap),
            initial_view_mode: ShellViewMode::SettingsCenter,
            initial_settings_section: SettingsSection::Updates,
            initial_work_panel_open: false,
            subscribe_bridge: false,
            ..ShellProps::default()
        })
    }

    for os in [Os::MacOs, Os::Windows, Os::Linux] {
        // 1. Main shell + Sidebar download ring + Expanded TrayPopover
        let root_tray = nsh_testing::windowed_root::<Wave5TrayShellRoot>();
        let mut app_tray = nsh_testing::Headless::start(desktop_config(root_tray, os))
            .expect("start tray headless");
        app_tray.first_render().expect("render tray shell");
        app_tray
            .wait_for("打开主窗口")
            .unwrap_or_else(|e| panic!("TrayPopover must render on {os:?}: {e}"));
        assert!(
            app_tray.shows("12.6 MB"),
            "sidebar progress ring MB rendered on {os:?}"
        );
        assert!(
            !app_tray
                .screen()
                .texts()
                .windows(3)
                .any(|labels| labels == ["空闲", "运行中", "需要你"])
        );
        assert!(
            app_tray.shows("需要你拍板"),
            "TrayPopover NeedsYou section rendered on {os:?}"
        );
        assert!(
            app_tray.shows("正在运行"),
            "TrayPopover Working section rendered on {os:?}"
        );
        for forbidden in [
            "ADR 61",
            "nsh-updater",
            "peer-native",
            "WAL checkpoint",
            "Pure Rust NSH 0.10.1",
            "Carbon",
        ] {
            assert!(
                !app_tray.shows(forbidden),
                "TrayPopover shell MUST NOT expose internal term {forbidden:?} on {os:?}"
            );
        }

        // 2. Settings -> Updates + Ed25519 Verified Ready + Graduated + FDA Drag Guide
        let root_upd = nsh_testing::windowed_root::<Wave5UpdatesFdaRoot>();
        let mut app_upd = nsh_testing::Headless::start(desktop_config(root_upd, os))
            .expect("start updates headless");
        app_upd.first_render().expect("render updates settings");
        app_upd
            .wait_for("Ed25519 验签通过")
            .unwrap_or_else(|e| panic!("Updates Ed25519 badge must render on {os:?}: {e}"));
        assert!(
            app_upd.shows("已自动切换至正式版通道"),
            "graduation receipt rendered cleanly without internal terms on {os:?}"
        );
        assert!(
            app_upd.shows("正式版通道（已自动切换）"),
            "channel summary graduation subtitle rendered cleanly on {os:?}"
        );
        assert!(
            app_upd.shows("优雅关闭核心并重启安装"),
            "graceful shutdown & restart CTA rendered on {os:?}"
        );
        assert!(
            app_upd.shows("macOS 完全磁盘访问引导"),
            "FDA drag guide card rendered on {os:?}"
        );
        assert!(
            app_upd.shows("打开系统设置"),
            "FDA open System Settings button rendered on {os:?}"
        );
        assert!(
            app_upd.shows("立即复检"),
            "FDA recheck button rendered on {os:?}"
        );
        for forbidden in [
            "ADR 61",
            "nsh-updater",
            "peer-native",
            "WAL checkpoint",
            "Pure Rust NSH 0.10.1",
            "Carbon",
            "auto_download=",
        ] {
            assert!(
                !app_upd.shows(forbidden),
                "Updates & FDA UI MUST NOT expose internal term {forbidden:?} on {os:?}"
            );
        }
    }
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn updater_bridge_beta_signed_download_and_tamper() {
    use peer_desktop_nsh::state::{AppCommand, RuntimeBridge};
    let tmp = TempDir::new().unwrap();
    let source = build_synthetic_app_dir(tmp.path(), "installed", b"PEER_BRIDGE", b"0.3.0-beta.2");
    let mut tar = vec![];
    let digest = nsh_updater::delta::tree(&source, &mut tar).unwrap();
    let (manifest, sig) = signed_manifest_routes(
        "beta",
        "0.3.0-beta.2",
        &nsh_updater::platform(),
        "/asset.tar",
        &digest,
        tar.len() as u64,
        None,
        TEST_ED25519_SECRET_B64,
    );
    let mut routes = HashMap::new();
    routes.insert("/asset.tar".into(), RouteBody::Bytes(tar.clone()));
    for prefix in ["ok", "bad"] {
        let mut signed = sig.clone();
        if prefix == "bad" {
            signed[0] ^= 1;
        }
        routes.insert(
            format!("/{prefix}/beta.json"),
            RouteBody::Bytes(manifest.clone()),
        );
        routes.insert(format!("/{prefix}/beta.json.sig"), RouteBody::Bytes(signed));
    }
    let server = LoopbackServer::start(routes).await;
    for prefix in ["bad", "ok"] {
        let mut cfg = UpdaterConfig::new("0.2.0-rc.1", TEST_ED25519_PUBLIC_B64);
        cfg.channel_preference = peer_desktop_nsh::updater::UpdateChannelPreference::Beta;
        cfg.auto_check_enabled = false;
        cfg.beta_manifest_url = format!("{}/{prefix}/beta.json", server.base_url);
        cfg.download_dir = tmp.path().join(prefix);
        let bridge = RuntimeBridge::updater_test_bridge(cfg);
        bridge.send_worker_command(AppCommand::CheckForUpdates);
        let wait = |phase| {
            let b = bridge.clone();
            async move {
                tokio::time::timeout(Duration::from_secs(6), async {
                    loop {
                        let s = b.snapshot();
                        if s.updater_state.phase == phase
                            || s.updater_state.phase == UpdaterPhase::Error
                        {
                            return s;
                        }
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                })
                .await
                .unwrap()
            }
        };
        let snap = wait(UpdaterPhase::Available).await;
        assert_eq!(server.hit_count("/asset.tar"), 0);
        assert_eq!(server.hit_count(&format!("/{prefix}/beta.json.sig")), 1);
        if prefix == "bad" {
            assert_eq!(snap.updater_state.phase, UpdaterPhase::Error);
            assert!(!snap.updater_state.signature_verified);
            continue;
        }
        assert!(
            snap.updater_state.signature_verified,
            "{:?}",
            snap.updater_state
        );
        bridge.send_worker_command(AppCommand::StartUpdateDownload { force_full: false });
        let final_state = wait(UpdaterPhase::ReadyToRestart).await;
        assert_eq!(
            final_state.updater_state.phase,
            UpdaterPhase::ReadyToRestart
        );
        assert_eq!(
            final_state.update_center.phase,
            UpdaterPhase::ReadyToRestart.as_str()
        );
        assert_eq!(final_state.updater_state.downloaded_bytes, tar.len() as u64);
        assert_eq!(
            fs::read(final_state.updater_state.staged_archive_path.unwrap()).unwrap(),
            tar
        );
    }
}

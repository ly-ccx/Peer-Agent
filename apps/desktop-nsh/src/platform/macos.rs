//! macOS NSH v0.10.1 launcher:
//! - Interactive mode: Window Model v2 via `nsh_platform_macos::run_app`.
//! - Silent offscreen capture / smoke mode (`PEER_NSH_CAPTURE_DIR` or `--smoke`):
//!   `NSApplicationActivationPolicy::Prohibited` + unshown `NSWindow`
//!   (`windowVisible == false && windowFocused == false && !app.isActive()`),
//!   rendering 4 lossless 2x Retina PNGs (`2560x1720`):
//!   1. `wave1-shell-paper-2x.png`
//!   2. `wave1-shell-obsidian-2x.png`
//!   3. `wave1-cats-icons-paper-2x.png`
//!   4. `wave1-cats-icons-obsidian-2x.png`

use crate::{
    rpc::SettingsSection,
    state::{
        AppCommand, CapturePopoverMode, RightPanelRoute, RuntimeBridge, ShellViewMode,
        apply_wave1_verification_fixture, apply_wave2_verification_fixture,
        apply_wave3_verification_fixture, apply_wave4_verification_fixture,
        apply_wave5_downloading_fixture, apply_wave5_verification_fixture,
    },
    ui::{self, theme::FrostTheme},
};
use nsh_platform_macos::{
    self as platform,
    objc2::{AnyThread, MainThreadMarker, MainThreadOnly, rc::autoreleasepool, runtime::AnyObject},
    objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSAutoresizingMaskOptions,
        NSBackingStoreType, NSBitmapImageFileType, NSBitmapImageRep, NSBitmapImageRepPropertyKey,
        NSColor, NSDeviceRGBColorSpace, NSEventMask, NSImage, NSView, NSVisualEffectBlendingMode,
        NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindow,
        NSWindowStyleMask, NSWindowTitleVisibility,
    },
    objc2_foundation::{
        NSData, NSDate, NSDefaultRunLoopMode, NSDictionary, NSPoint, NSRect, NSSize,
    },
};
use serde_json::json;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::ExitCode,
    time::{Duration, Instant},
};

const WINDOW_WIDTH: i32 = 1280;
const WINDOW_HEIGHT: i32 = 860;
const RETINA_WIDTH: isize = 2560;
const RETINA_HEIGHT: isize = 1720;

/// Updates the macOS Dock icon using audited public AppKit APIs (`NSData`, `NSImage`,
/// `NSApplication::setApplicationIconImage`). Must run on the macOS main thread.
pub(crate) fn set_macos_dock_icon_bytes(png_bytes: &[u8]) -> bool {
    if png_bytes.is_empty() {
        return false;
    }
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let data = NSData::with_bytes(png_bytes);
    let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) else {
        return false;
    };
    let app = NSApplication::sharedApplication(mtm);
    // SAFETY: `NSApplication::setApplicationIconImage` is a public AppKit selector
    // called on the main thread (`mtm`) with a valid retained `NSImage`.
    unsafe { app.setApplicationIconImage(Some(&image)) };
    true
}

pub fn run() -> ExitCode {
    if env::var_os("PEER_NSH_PERF_PROBE").is_some() {
        return run_silent_perf_probe();
    }
    if let Some(capture_dir) = env::var_os("PEER_NSH_CAPTURE_DIR").map(PathBuf::from) {
        return run_silent_capture(&capture_dir);
    }
    if env::args().any(|a| a == "--smoke") {
        return run_silent_smoke();
    }

    let bridge = RuntimeBridge::global();
    bridge.start_core_worker();

    let options = platform::AppOptions {
        app_id: "com.peeragent.desktop".to_owned(),
        title: "Peer Agent".to_owned(),
        size: (WINDOW_WIDTH, WINDOW_HEIGHT),
        keep_alive_on_close: true,
        ..platform::AppOptions::default()
    };

    let code = platform::run_app(platform::AppSource::Rust(ui::root()), options);
    bridge.shutdown_blocking(false, Duration::from_secs(3));
    code
}

fn run_silent_smoke() -> ExitCode {
    let tmp = env::temp_dir().join(format!("peer-nsh-smoke-{}", std::process::id()));
    let code = run_silent_capture(&tmp);
    let _ = fs::remove_dir_all(&tmp);
    code
}

fn wait_run_loop_once(app: &NSApplication, step: Duration) {
    autoreleasepool(|_| {
        let until = NSDate::dateWithTimeIntervalSinceNow(step.as_secs_f64());
        // SAFETY: NSDefaultRunLoopMode is a static Foundation constant; pumping
        // queued AppKit events on the main thread keeps the hidden surface ticking.
        let mode = unsafe { NSDefaultRunLoopMode };
        if let Some(ev) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
            NSEventMask::Any,
            Some(&until),
            mode,
            true,
        ) {
            app.sendEvent(&ev);
        }
    });
}

fn pump_run_loop(app: &NSApplication, duration: Duration) {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        wait_run_loop_once(app, Duration::from_millis(15));
    }
}

fn create_hidden_offscreen_window(
    mtm: MainThreadMarker,
    size: NSSize,
) -> nsh_platform_macos::objc2::rc::Retained<NSWindow> {
    // SAFETY: Main-thread creation of an unshown offscreen NSWindow used exclusively
    // to host the embedded NSH AppView; `setReleasedWhenClosed(false)` prevents double-free.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(60.0, 60.0), size),
            NSWindowStyleMask::Titled
                | NSWindowStyleMask::Resizable
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::FullSizeContentView
                | NSWindowStyleMask::Miniaturizable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: Rust `Retained<NSWindow>` owns the window lifetime cleanly.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    window.setTitlebarAppearsTransparent(true);
    window.setOpaque(false);
    window.setBackgroundColor(Some(&NSColor::clearColor()));
    window
}

fn capture_retina_png(view: &NSView, out_path: &Path) -> Result<(isize, isize), String> {
    let bounds = view.bounds();
    view.layoutSubtreeIfNeeded();
    view.displayIfNeeded();

    let cached = view
        .bitmapImageRepForCachingDisplayInRect(bounds)
        .ok_or_else(|| "AppKit returned no bitmapImageRep".to_owned())?;

    let rep = if cached.pixelsWide() == RETINA_WIDTH && cached.pixelsHigh() == RETINA_HEIGHT {
        cached
    } else {
        // SAFETY: Allocates an RGBA8 offscreen NSBitmapImageRep backed by AppKit
        // (null planes instructs AppKit to allocate and own the backing buffer) so
        // 1x CI displays still render native 2x Retina (2560x1720) without upscaling.
        let bitmap = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(),
                std::ptr::null_mut(),
                RETINA_WIDTH,
                RETINA_HEIGHT,
                8,
                4,
                true,
                false,
                NSDeviceRGBColorSpace,
                0,
                0,
            )
        }
        .ok_or_else(|| "failed allocating 2x Retina NSBitmapImageRep".to_owned())?;
        bitmap.setSize(bounds.size);
        bitmap
    };

    view.cacheDisplayInRect_toBitmapImageRep(bounds, &rep);

    let props = NSDictionary::<NSBitmapImageRepPropertyKey, AnyObject>::new();
    // SAFETY: Empty NSDictionary requests lossless PNG encoding from `rep`'s backing buffer.
    let data =
        unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &props) }
            .ok_or_else(|| "PNG encoding failed".to_owned())?;

    fs::write(out_path, data.to_vec())
        .map_err(|err| format!("failed writing {}: {err}", out_path.display()))?;
    Ok((rep.pixelsWide(), rep.pixelsHigh()))
}

struct ShotSpec {
    key: &'static str,
    file: &'static str,
    mode: ShellViewMode,
    theme: FrostTheme,
    select_group: Option<&'static str>,
    select_bot_idx: Option<usize>,
    popover: CapturePopoverMode,
    right_route: Option<RightPanelRoute>,
    settings_section: Option<SettingsSection>,
    bot_drawer_open: bool,
}

fn sleep_run_loop_idle(app: &NSApplication, duration: Duration) {
    let deadline = Instant::now() + duration;
    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        wait_run_loop_once(app, deadline.saturating_duration_since(now));
    }
}

fn run_silent_perf_probe() -> ExitCode {
    use std::io::Write as _;

    let process_start = Instant::now();
    let Some(mtm) = MainThreadMarker::new() else {
        eprintln!("silent perf probe must run on macOS main thread");
        return ExitCode::FAILURE;
    };

    let bridge = RuntimeBridge::global();
    bridge.set_embedded_capture(true);
    bridge.start_core_worker();

    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
    app.finishLaunching();

    let size = NSSize::new(f64::from(WINDOW_WIDTH), f64::from(WINDOW_HEIGHT));
    let window = create_hidden_offscreen_window(mtm, size);

    let glass = NSVisualEffectView::initWithFrame(
        NSVisualEffectView::alloc(mtm),
        NSRect::new(NSPoint::ZERO, size),
    );
    glass.setMaterial(NSVisualEffectMaterial::Sidebar);
    glass.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
    glass.setState(NSVisualEffectState::Active);
    window.setContentView(Some(&glass));

    let surface = platform::AppView::new(
        mtm,
        platform::AppOptions {
            app_id: "com.peeragent.desktop".to_owned(),
            title: "Peer Agent".to_owned(),
            size: (WINDOW_WIDTH, WINDOW_HEIGHT),
            appearance: platform::Appearance::Light,
            background: true,
            ..platform::AppOptions::default()
        },
    );
    let view = surface.view();
    view.setFrame(glass.bounds());
    view.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    glass.addSubview(&view);
    surface.load(platform::App::Rust(ui::root()));

    let ready_deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < ready_deadline {
        if bridge.snapshot().ready {
            break;
        }
        wait_run_loop_once(&app, Duration::from_millis(2));
    }
    let core_ready_ms = process_start.elapsed().as_secs_f64() * 1000.0;

    view.layoutSubtreeIfNeeded();
    view.displayIfNeeded();
    let first_frame_ms = process_start.elapsed().as_secs_f64() * 1000.0;

    let idle_hold_secs = env::var("PEER_NSH_IDLE_HOLD_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(0);
    if idle_hold_secs > 0 {
        let snap_before = bridge.snapshot();
        println!(
            "PERF_PROBE_IDLE_START pid={} daemon_pid={}",
            std::process::id(),
            snap_before.daemon_pid
        );
        let _ = std::io::stdout().flush();
        sleep_run_loop_idle(&app, Duration::from_secs(idle_hold_secs));
        println!("PERF_PROBE_IDLE_END");
        let _ = std::io::stdout().flush();
    }

    let visible = window.isVisible();
    let focused = window.isKeyWindow();
    let active = app.isActive();
    let snap = bridge.snapshot();
    let report = json!({
        "mode": "perf_probe",
        "pid": std::process::id(),
        "windowVisible": visible,
        "windowFocused": focused,
        "appActive": active,
        "activationPolicy": "Prohibited",
        "connected": snap.connected,
        "ready": snap.ready,
        "generation": snap.generation,
        "serverVersion": snap.server_version,
        "daemonPid": snap.daemon_pid,
        "botCount": snap.bots.len(),
        "groupCount": snap.groups.len(),
        "coreReadyMs": (core_ready_ms * 100.0).round() / 100.0,
        "firstFrameMs": (first_frame_ms * 100.0).round() / 100.0,
        "idleHoldSecs": idle_hold_secs,
        "lastError": snap.last_error,
    });
    if let Ok(text) = serde_json::to_string_pretty(&report) {
        if let Some(out_file) = env::var_os("PEER_NSH_PERF_OUT").map(PathBuf::from) {
            let _ = fs::write(out_file, format!("{text}\n"));
        }
        println!("{text}");
    }

    surface.stop();
    bridge.shutdown_blocking(true, Duration::from_secs(5));
    if visible || focused || active || !snap.connected {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn run_silent_capture(capture_dir: &Path) -> ExitCode {
    if let Err(err) = fs::create_dir_all(capture_dir) {
        eprintln!(
            "failed creating capture dir {}: {err}",
            capture_dir.display()
        );
        return ExitCode::FAILURE;
    }

    let Some(mtm) = MainThreadMarker::new() else {
        eprintln!("silent capture must run on macOS main thread");
        return ExitCode::FAILURE;
    };

    let bridge = RuntimeBridge::global();
    bridge.set_embedded_capture(true);
    bridge.start_core_worker();

    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
    app.finishLaunching();

    let size = NSSize::new(f64::from(WINDOW_WIDTH), f64::from(WINDOW_HEIGHT));
    let window = create_hidden_offscreen_window(mtm, size);

    let glass = NSVisualEffectView::initWithFrame(
        NSVisualEffectView::alloc(mtm),
        NSRect::new(NSPoint::ZERO, size),
    );
    glass.setMaterial(NSVisualEffectMaterial::Sidebar);
    glass.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
    glass.setState(NSVisualEffectState::Active);
    window.setContentView(Some(&glass));

    let surface = platform::AppView::new(
        mtm,
        platform::AppOptions {
            app_id: "com.peeragent.desktop".to_owned(),
            title: "Peer Agent".to_owned(),
            size: (WINDOW_WIDTH, WINDOW_HEIGHT),
            appearance: platform::Appearance::Light,
            background: true,
            ..platform::AppOptions::default()
        },
    );
    let view = surface.view();
    view.setFrame(glass.bounds());
    view.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    glass.addSubview(&view);
    surface.load(platform::App::Rust(ui::root()));

    // Wait up to 8s for LocalCoreClient bootstrap + initial render commit.
    let ready_deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < ready_deadline {
        pump_run_loop(&app, Duration::from_millis(60));
        if bridge.snapshot().ready {
            break;
        }
    }

    let capture_suite = env::var("PEER_NSH_CAPTURE_SUITE").unwrap_or_default();
    let is_real_parity = capture_suite.eq_ignore_ascii_case("real-parity");
    let is_wave2 = capture_suite.eq_ignore_ascii_case("wave2");
    let is_wave3 = capture_suite.eq_ignore_ascii_case("wave3");
    let is_wave4 = capture_suite.eq_ignore_ascii_case("wave4");
    let is_wave5 = capture_suite.eq_ignore_ascii_case("wave5");
    let is_wave6 = capture_suite.eq_ignore_ascii_case("wave6");

    // Hydrate rich verification scene (preserving live Core connection/generation/PID metadata).
    if is_real_parity {
        // Strictly live peer-native data (ZERO mock fixtures!): wait until sidecar hydration
        // populates grouped providers and the dynamic runtime catalog.
        let hydrate_deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < hydrate_deadline {
            pump_run_loop(&app, Duration::from_millis(80));
            let s = bridge.snapshot();
            if s.ready && s.runtime_catalog.loaded && !s.providers.is_empty() {
                break;
            }
        }
        bridge.send_ui_command(AppCommand::SetWorkPanelOpen(true));
        pump_run_loop(&app, Duration::from_millis(320));
    } else if is_wave6 {
        if env::var_os("PEER_NSH_PRESERVE_LIVE_DATA").is_none() {
            bridge.update_snapshot(apply_wave5_verification_fixture);
        }
        bridge.send_ui_command(AppCommand::SetWorkPanelOpen(true));
        pump_run_loop(&app, Duration::from_millis(320));
    } else if is_wave5 {
        bridge.update_snapshot(apply_wave5_downloading_fixture);
        bridge.send_ui_command(AppCommand::SetWorkPanelOpen(true));
        pump_run_loop(&app, Duration::from_millis(320));
    } else if is_wave4 {
        bridge.update_snapshot(apply_wave4_verification_fixture);
        bridge.send_ui_command(AppCommand::SetWorkPanelOpen(true));
        pump_run_loop(&app, Duration::from_millis(320));
    } else if is_wave3 {
        bridge.update_snapshot(apply_wave3_verification_fixture);
        bridge.send_ui_command(AppCommand::SetWorkPanelOpen(true));
        pump_run_loop(&app, Duration::from_millis(320));
    } else if is_wave2 {
        bridge.update_snapshot(apply_wave2_verification_fixture);
        bridge.send_ui_command(AppCommand::SetWorkPanelOpen(true));
        pump_run_loop(&app, Duration::from_millis(300));
    } else if bridge.snapshot().bots.len() < 2 {
        bridge.update_snapshot(apply_wave1_verification_fixture);
        bridge.send_ui_command(AppCommand::SetWorkPanelOpen(true));
        pump_run_loop(&app, Duration::from_millis(250));
    }

    let specs: Vec<ShotSpec> = if is_real_parity {
        vec![
            ShotSpec {
                key: "runtimesPaper",
                file: "real-parity-runtimes-paper-2x.png",
                mode: ShellViewMode::SettingsCenter,
                theme: FrostTheme::Paper,
                select_group: None,
                select_bot_idx: Some(0),
                popover: CapturePopoverMode::None,
                right_route: None,
                settings_section: Some(SettingsSection::Runtimes),
                bot_drawer_open: false,
            },
            ShotSpec {
                key: "runtimesObsidian",
                file: "real-parity-runtimes-obsidian-2x.png",
                mode: ShellViewMode::SettingsCenter,
                theme: FrostTheme::Obsidian,
                select_group: None,
                select_bot_idx: Some(0),
                popover: CapturePopoverMode::None,
                right_route: None,
                settings_section: Some(SettingsSection::Runtimes),
                bot_drawer_open: false,
            },
            ShotSpec {
                key: "routingPaper",
                file: "real-parity-routing-paper-2x.png",
                mode: ShellViewMode::SettingsCenter,
                theme: FrostTheme::Paper,
                select_group: None,
                select_bot_idx: Some(0),
                popover: CapturePopoverMode::None,
                right_route: None,
                settings_section: Some(SettingsSection::Routing),
                bot_drawer_open: false,
            },
            ShotSpec {
                key: "routingObsidian",
                file: "real-parity-routing-obsidian-2x.png",
                mode: ShellViewMode::SettingsCenter,
                theme: FrostTheme::Obsidian,
                select_group: None,
                select_bot_idx: Some(0),
                popover: CapturePopoverMode::None,
                right_route: None,
                settings_section: Some(SettingsSection::Routing),
                bot_drawer_open: false,
            },
            ShotSpec {
                key: "usagePaper",
                file: "real-parity-usage-paper-2x.png",
                mode: ShellViewMode::SettingsCenter,
                theme: FrostTheme::Paper,
                select_group: None,
                select_bot_idx: Some(0),
                popover: CapturePopoverMode::None,
                right_route: None,
                settings_section: Some(SettingsSection::Usage),
                bot_drawer_open: false,
            },
            ShotSpec {
                key: "usageObsidian",
                file: "real-parity-usage-obsidian-2x.png",
                mode: ShellViewMode::SettingsCenter,
                theme: FrostTheme::Obsidian,
                select_group: None,
                select_bot_idx: Some(0),
                popover: CapturePopoverMode::None,
                right_route: None,
                settings_section: Some(SettingsSection::Usage),
                bot_drawer_open: false,
            },
            ShotSpec {
                key: "providersPaper",
                file: "real-parity-providers-paper-2x.png",
                mode: ShellViewMode::SettingsCenter,
                theme: FrostTheme::Paper,
                select_group: None,
                select_bot_idx: Some(0),
                popover: CapturePopoverMode::None,
                right_route: None,
                settings_section: Some(SettingsSection::Providers),
                bot_drawer_open: false,
            },
            ShotSpec {
                key: "providersObsidian",
                file: "real-parity-providers-obsidian-2x.png",
                mode: ShellViewMode::SettingsCenter,
                theme: FrostTheme::Obsidian,
                select_group: None,
                select_bot_idx: Some(0),
                popover: CapturePopoverMode::None,
                right_route: None,
                settings_section: Some(SettingsSection::Providers),
                bot_drawer_open: false,
            },
            ShotSpec {
                key: "composerPaper",
                file: "real-parity-composer-paper-2x.png",
                mode: ShellViewMode::Main,
                theme: FrostTheme::Paper,
                select_group: None,
                select_bot_idx: Some(0),
                popover: CapturePopoverMode::RuntimeCapsule,
                right_route: None,
                settings_section: None,
                bot_drawer_open: false,
            },
            ShotSpec {
                key: "composerObsidian",
                file: "real-parity-composer-obsidian-2x.png",
                mode: ShellViewMode::Main,
                theme: FrostTheme::Obsidian,
                select_group: None,
                select_bot_idx: Some(0),
                popover: CapturePopoverMode::RuntimeCapsule,
                right_route: None,
                settings_section: None,
                bot_drawer_open: false,
            },
        ]
    } else if is_wave6 {
        // Live captures exercise the same identity-based default as cold launch.
        let selection = env::var_os("PEER_NSH_PRESERVE_LIVE_DATA")
            .is_none()
            .then_some(0);
        vec![
            ShotSpec {
                key: "shellPaper",
                file: "wave6-shell-paper-2x.png",
                mode: ShellViewMode::Main,
                theme: FrostTheme::Paper,
                select_group: None,
                select_bot_idx: selection,
                popover: CapturePopoverMode::None,
                right_route: None,
                settings_section: None,
                bot_drawer_open: false,
            },
            ShotSpec {
                key: "shellObsidian",
                file: "wave6-shell-obsidian-2x.png",
                mode: ShellViewMode::Main,
                theme: FrostTheme::Obsidian,
                select_group: None,
                select_bot_idx: selection,
                popover: CapturePopoverMode::None,
                right_route: None,
                settings_section: None,
                bot_drawer_open: false,
            },
            ShotSpec {
                key: "settingsUpdatesPaper",
                file: "wave6-settings-updates-paper-2x.png",
                mode: ShellViewMode::SettingsCenter,
                theme: FrostTheme::Paper,
                select_group: None,
                select_bot_idx: selection,
                popover: CapturePopoverMode::None,
                right_route: None,
                settings_section: Some(SettingsSection::Updates),
                bot_drawer_open: false,
            },
            ShotSpec {
                key: "settingsUpdatesObsidian",
                file: "wave6-settings-updates-obsidian-2x.png",
                mode: ShellViewMode::SettingsCenter,
                theme: FrostTheme::Obsidian,
                select_group: None,
                select_bot_idx: selection,
                popover: CapturePopoverMode::None,
                right_route: None,
                settings_section: Some(SettingsSection::Updates),
                bot_drawer_open: false,
            },
        ]
    } else if is_wave5 {
        vec![
            ShotSpec {
                key: "trayPopoverPaper",
                file: "wave5-tray-popover-paper-2x.png",
                mode: ShellViewMode::Main,
                theme: FrostTheme::Paper,
                select_group: None,
                select_bot_idx: Some(0),
                popover: CapturePopoverMode::TrayPopover,
                right_route: None,
                settings_section: None,
                bot_drawer_open: false,
            },
            ShotSpec {
                key: "trayPopoverObsidian",
                file: "wave5-tray-popover-obsidian-2x.png",
                mode: ShellViewMode::Main,
                theme: FrostTheme::Obsidian,
                select_group: None,
                select_bot_idx: Some(0),
                popover: CapturePopoverMode::TrayPopover,
                right_route: None,
                settings_section: None,
                bot_drawer_open: false,
            },
            ShotSpec {
                key: "updaterFdaPaper",
                file: "wave5-updater-fda-paper-2x.png",
                mode: ShellViewMode::SettingsCenter,
                theme: FrostTheme::Paper,
                select_group: None,
                select_bot_idx: Some(0),
                popover: CapturePopoverMode::None,
                right_route: None,
                settings_section: Some(SettingsSection::Updates),
                bot_drawer_open: false,
            },
            ShotSpec {
                key: "updaterFdaObsidian",
                file: "wave5-updater-fda-obsidian-2x.png",
                mode: ShellViewMode::SettingsCenter,
                theme: FrostTheme::Obsidian,
                select_group: None,
                select_bot_idx: Some(0),
                popover: CapturePopoverMode::None,
                right_route: None,
                settings_section: Some(SettingsSection::Updates),
                bot_drawer_open: false,
            },
        ]
    } else if is_wave4 {
        vec![
            ShotSpec {
                key: "settingsEnginesPaper",
                file: "wave4-settings-engines-paper-2x.png",
                mode: ShellViewMode::SettingsCenter,
                theme: FrostTheme::Paper,
                select_group: None,
                select_bot_idx: Some(0),
                popover: CapturePopoverMode::None,
                right_route: None,
                settings_section: Some(SettingsSection::Runtimes),
                bot_drawer_open: false,
            },
            ShotSpec {
                key: "settingsEnginesObsidian",
                file: "wave4-settings-engines-obsidian-2x.png",
                mode: ShellViewMode::SettingsCenter,
                theme: FrostTheme::Obsidian,
                select_group: None,
                select_bot_idx: Some(0),
                popover: CapturePopoverMode::None,
                right_route: None,
                settings_section: Some(SettingsSection::Runtimes),
                bot_drawer_open: false,
            },
            ShotSpec {
                key: "catWorkshopUsagePaper",
                file: "wave4-cat-workshop-usage-paper-2x.png",
                mode: ShellViewMode::Main,
                theme: FrostTheme::Paper,
                select_group: None,
                select_bot_idx: Some(1),
                popover: CapturePopoverMode::None,
                right_route: None,
                settings_section: None,
                bot_drawer_open: true,
            },
            ShotSpec {
                key: "catWorkshopUsageObsidian",
                file: "wave4-cat-workshop-usage-obsidian-2x.png",
                mode: ShellViewMode::Main,
                theme: FrostTheme::Obsidian,
                select_group: None,
                select_bot_idx: Some(1),
                popover: CapturePopoverMode::None,
                right_route: None,
                settings_section: None,
                bot_drawer_open: true,
            },
        ]
    } else if is_wave3 {
        vec![
            ShotSpec {
                key: "matterDetailPaper",
                file: "wave3-matter-detail-paper-2x.png",
                mode: ShellViewMode::Main,
                theme: FrostTheme::Paper,
                select_group: None,
                select_bot_idx: Some(0),
                popover: CapturePopoverMode::None,
                right_route: Some(RightPanelRoute::MatterDetail("matter-w3-593".to_owned())),
                settings_section: None,
                bot_drawer_open: false,
            },
            ShotSpec {
                key: "matterDetailObsidian",
                file: "wave3-matter-detail-obsidian-2x.png",
                mode: ShellViewMode::Main,
                theme: FrostTheme::Obsidian,
                select_group: None,
                select_bot_idx: Some(0),
                popover: CapturePopoverMode::None,
                right_route: Some(RightPanelRoute::MatterDetail("matter-w3-593".to_owned())),
                settings_section: None,
                bot_drawer_open: false,
            },
            ShotSpec {
                key: "workbenchDiffPaper",
                file: "wave3-workbench-diff-paper-2x.png",
                mode: ShellViewMode::ResourceWindowPreview,
                theme: FrostTheme::Paper,
                select_group: None,
                select_bot_idx: None,
                popover: CapturePopoverMode::None,
                right_route: None,
                settings_section: None,
                bot_drawer_open: false,
            },
            ShotSpec {
                key: "workbenchDiffObsidian",
                file: "wave3-workbench-diff-obsidian-2x.png",
                mode: ShellViewMode::ResourceWindowPreview,
                theme: FrostTheme::Obsidian,
                select_group: None,
                select_bot_idx: None,
                popover: CapturePopoverMode::None,
                right_route: None,
                settings_section: None,
                bot_drawer_open: false,
            },
        ]
    } else if is_wave2 {
        vec![
            ShotSpec {
                key: "conversationPaper",
                file: "wave2-conversation-paper-2x.png",
                mode: ShellViewMode::Main,
                theme: FrostTheme::Paper,
                select_group: None,
                select_bot_idx: Some(0),
                popover: CapturePopoverMode::None,
                right_route: None,
                settings_section: None,
                bot_drawer_open: false,
            },
            ShotSpec {
                key: "conversationObsidian",
                file: "wave2-conversation-obsidian-2x.png",
                mode: ShellViewMode::Main,
                theme: FrostTheme::Obsidian,
                select_group: None,
                select_bot_idx: Some(0),
                popover: CapturePopoverMode::None,
                right_route: None,
                settings_section: None,
                bot_drawer_open: false,
            },
            ShotSpec {
                key: "groupComposerPaper",
                file: "wave2-group-composer-paper-2x.png",
                mode: ShellViewMode::Main,
                theme: FrostTheme::Paper,
                select_group: Some("grp-v020-train"),
                select_bot_idx: None,
                popover: CapturePopoverMode::MentionPicker,
                right_route: None,
                settings_section: None,
                bot_drawer_open: false,
            },
            ShotSpec {
                key: "groupComposerObsidian",
                file: "wave2-group-composer-obsidian-2x.png",
                mode: ShellViewMode::Main,
                theme: FrostTheme::Obsidian,
                select_group: Some("grp-v020-train"),
                select_bot_idx: None,
                popover: CapturePopoverMode::MentionPicker,
                right_route: None,
                settings_section: None,
                bot_drawer_open: false,
            },
        ]
    } else {
        vec![
            ShotSpec {
                key: "shellPaper",
                file: "wave1-shell-paper-2x.png",
                mode: ShellViewMode::Main,
                theme: FrostTheme::Paper,
                select_group: None,
                select_bot_idx: None,
                popover: CapturePopoverMode::None,
                right_route: None,
                settings_section: None,
                bot_drawer_open: false,
            },
            ShotSpec {
                key: "shellObsidian",
                file: "wave1-shell-obsidian-2x.png",
                mode: ShellViewMode::Main,
                theme: FrostTheme::Obsidian,
                select_group: None,
                select_bot_idx: None,
                popover: CapturePopoverMode::None,
                right_route: None,
                settings_section: None,
                bot_drawer_open: false,
            },
            ShotSpec {
                key: "catsIconsPaper",
                file: "wave1-cats-icons-paper-2x.png",
                mode: ShellViewMode::Showcase,
                theme: FrostTheme::Paper,
                select_group: None,
                select_bot_idx: None,
                popover: CapturePopoverMode::None,
                right_route: None,
                settings_section: None,
                bot_drawer_open: false,
            },
            ShotSpec {
                key: "catsIconsObsidian",
                file: "wave1-cats-icons-obsidian-2x.png",
                mode: ShellViewMode::Showcase,
                theme: FrostTheme::Obsidian,
                select_group: None,
                select_bot_idx: None,
                popover: CapturePopoverMode::None,
                right_route: None,
                settings_section: None,
                bot_drawer_open: false,
            },
        ]
    };

    let mut any_visible = false;
    let mut any_focused = false;
    let mut any_active = false;
    let mut shots_json = serde_json::Map::new();

    for spec in &specs {
        if is_wave5 {
            if spec.settings_section == Some(SettingsSection::Updates) {
                bridge.update_snapshot(apply_wave5_verification_fixture);
            } else {
                bridge.update_snapshot(apply_wave5_downloading_fixture);
            }
        }
        if let Some(sec) = spec.settings_section {
            bridge.send_ui_command(AppCommand::OpenSettingsSection(sec));
        } else {
            bridge.send_ui_command(AppCommand::SetViewMode(spec.mode));
            if let Some(gid) = spec.select_group {
                bridge.send_ui_command(AppCommand::SelectGroup(gid.to_owned()));
            } else if let Some(idx) = spec.select_bot_idx {
                bridge.send_ui_command(AppCommand::SelectBot(idx));
            }
            bridge.send_ui_command(AppCommand::SetBotDrawerOpen(spec.bot_drawer_open));
        }
        bridge.send_ui_command(AppCommand::SetCapturePopover(spec.popover));
        if let Some(ref route) = spec.right_route {
            bridge.send_ui_command(AppCommand::SetRightPanelRoute(route.clone()));
        }
        bridge.send_ui_command(AppCommand::SetTheme(spec.theme));
        surface.set_appearance(if spec.theme.is_dark() {
            platform::Appearance::Dark
        } else {
            platform::Appearance::Light
        });
        pump_run_loop(&app, Duration::from_millis(550));

        let visible = window.isVisible();
        let focused = window.isKeyWindow();
        let active = app.isActive();
        any_visible |= visible;
        any_focused |= focused;
        any_active |= active;
        if visible || focused || active {
            eprintln!(
                "SILENT INVARIANT VIOLATED ({}): visible={visible} focused={focused} active={active}",
                spec.key
            );
            surface.stop();
            bridge.shutdown_blocking(true, Duration::from_secs(5));
            return ExitCode::FAILURE;
        }

        let out_path = capture_dir.join(spec.file);
        let (w, h) = match capture_retina_png(&view, &out_path) {
            Ok(dims) => dims,
            Err(err) => {
                eprintln!("{} capture failed: {err}", spec.key);
                surface.stop();
                bridge.shutdown_blocking(true, Duration::from_secs(5));
                return ExitCode::FAILURE;
            }
        };
        shots_json.insert(
            spec.key.to_owned(),
            json!({
                "path": out_path.to_string_lossy(),
                "width": w,
                "height": h,
            }),
        );
    }

    let snap = bridge.snapshot();
    let report = json!({
        "windowVisible": any_visible,
        "windowFocused": any_focused,
        "appActive": any_active,
        "activationPolicy": "Prohibited",
        "connected": snap.connected,
        "ready": snap.ready,
        "providerCount": snap.providers.len(),
        "catalogLoaded": snap.runtime_catalog.loaded,
        "generation": snap.generation,
        "serverVersion": snap.server_version,
        "daemonPid": snap.daemon_pid,
        "botCount": snap.bots.len(),
        "groupCount": snap.groups.len(),
        "shots": shots_json,
    });

    if let Ok(text) = serde_json::to_string_pretty(&report) {
        let _ = fs::write(capture_dir.join("capture-report.json"), format!("{text}\n"));
        println!("{text}");
    }

    surface.stop();
    bridge.shutdown_blocking(true, Duration::from_secs(5));
    ExitCode::SUCCESS
}

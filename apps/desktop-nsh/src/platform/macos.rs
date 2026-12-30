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
        NSAppearanceCustomization, NSApplication, NSApplicationActivationPolicy,
        NSAutoresizingMaskOptions, NSBackingStoreType, NSBezierPath, NSBitmapImageFileType,
        NSBitmapImageRep, NSBitmapImageRepPropertyKey, NSColor, NSCompositingOperation,
        NSDeviceRGBColorSpace, NSEventMask, NSGraphicsContext, NSImage, NSView,
        NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState,
        NSVisualEffectView, NSWindow, NSWindowStyleMask, NSWindowTitleVisibility,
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

pub(super) fn reduce_motion() -> bool {
    platform::objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}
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

#[cfg(feature = "local-selftest")]
mod selftest;

pub fn run() -> ExitCode {
    #[cfg(feature = "local-selftest")]
    if let Err(err) = selftest::prepare() {
        eprintln!("R46 self-test launch failed: {err}");
        return ExitCode::FAILURE;
    }
    #[cfg(feature = "local-acceptance")]
    if crate::state::resolve_data_home().is_none_or(|home| {
        peer_core_rpc::daemon::check_acceptance_destination(&home).is_err()
    }) || env::var_os("PEER_NSH_PERF_PROBE").is_some()
        || env::var_os("PEER_NSH_CAPTURE_DIR").is_some()
        || env::args().any(|a| a == "--smoke")
    {
        return ExitCode::FAILURE;
    }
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
        app_id: peer_core_rpc::local_client::p01_bundle::HOST_BUNDLE_IDENTIFIER.to_owned(),
        title: ui::MAIN_TITLE.to_owned(),
        size: (WINDOW_WIDTH, WINDOW_HEIGHT),
        keep_alive_on_close: !cfg!(feature = "local-selftest"),
        ..platform::AppOptions::default()
    };

    let code = platform::run_app(platform::AppSource::Rust(ui::root()), options);
    bridge.shutdown_blocking(cfg!(feature = "local-selftest"), Duration::from_secs(3));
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

// The shell draws SDR content. Leave system glass, opacity and vibrancy alone.
fn use_standard_color_space(window: &NSWindow) {
    window.setColorSpace(Some(
        &platform::objc2_app_kit::NSColorSpace::sRGBColorSpace(),
    ));
}

/// NSH owns native window creation. Resolve only our titled main shell after
/// its initial layout, without changing the key window or activating the app.
pub(crate) fn configure_main_color_space() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let windows = NSApplication::sharedApplication(mtm).windows();
    for i in 0..windows.count() {
        let window = windows.objectAtIndex(i);
        if window.styleMask().contains(NSWindowStyleMask::Titled)
            && window.title().to_string() == ui::MAIN_TITLE
        {
            use_standard_color_space(&window);
        }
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
    if env::var_os("PEER_NSH_PROBE_NATIVE_GAMUT").is_none() {
        use_standard_color_space(&window);
    }
    window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    window.setTitlebarAppearsTransparent(true);
    window.setOpaque(false);
    window.setBackgroundColor(Some(&NSColor::clearColor()));
    window
}

fn capture_retina_png(
    view: &NSView,
    theme: FrostTheme,
    out_path: &Path,
) -> Result<(isize, isize), String> {
    let bounds = view.bounds();
    view.layoutSubtreeIfNeeded();
    view.displayIfNeeded();

    let alloc_2x = || {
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
        Ok::<_, String>(bitmap)
    };

    let cached = view
        .bitmapImageRepForCachingDisplayInRect(bounds)
        .ok_or_else(|| "AppKit returned no bitmapImageRep".to_owned())?;
    let raw = if cached.pixelsWide() == RETINA_WIDTH && cached.pixelsHigh() == RETINA_HEIGHT {
        cached
    } else {
        alloc_2x()?
    };
    view.cacheDisplayInRect_toBitmapImageRep(bounds, &raw);

    // Composite over an opaque neutral window backing (matching WindowServer behind-window
    // composition on a real desktop) so translucent glass chrome never emits semi-transparent
    // A<255 background pixels adjacent to A=255 CJK glyphs (which causes premultiplied-alpha
    // chromatic ringing / stroke hollowing when viewers downscale 2x Retina PNGs).
    let rep = view
        .bitmapImageRepForCachingDisplayInRect(bounds)
        .filter(|b| b.pixelsWide() == RETINA_WIDTH && b.pixelsHigh() == RETINA_HEIGHT)
        .map(Ok)
        .unwrap_or_else(alloc_2x)?;
    let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep).ok_or_else(|| {
        "failed creating NSGraphicsContext for opaque capture composite".to_owned()
    })?;
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&context));
    let (r, g, b) = if theme.is_dark() {
        (21.0 / 255.0, 21.0 / 255.0, 24.0 / 255.0)
    } else {
        (239.0 / 255.0, 239.0 / 255.0, 241.0 / 255.0)
    };
    NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.0).setFill();
    NSBezierPath::fillRect(bounds);
    // SAFETY: Draws the captured view bitmap SourceOver onto the opaque backing rect.
    unsafe {
        raw.drawInRect_fromRect_operation_fraction_respectFlipped_hints(
            bounds,
            NSRect::ZERO,
            NSCompositingOperation::SourceOver,
            1.0,
            false,
            None,
        );
    }
    context.flushGraphics();
    NSGraphicsContext::restoreGraphicsState_class();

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

    let timings = env::var_os("PEER_NSH_START_TIMINGS").is_some();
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
    if timings {
        eprintln!(
            "START_TIMING surface_loaded_ms={:.2}",
            process_start.elapsed().as_secs_f64() * 1000.0
        );
    }

    let ready_deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < ready_deadline {
        if bridge.snapshot().ready {
            break;
        }
        wait_run_loop_once(&app, Duration::from_millis(2));
    }
    let core_ready_ms = process_start.elapsed().as_secs_f64() * 1000.0;
    if timings {
        eprintln!("START_TIMING core_ready_ms={core_ready_ms:.2}");
    }

    // Wait until the UI thread has actually published a `ready == true` frame
    // through `RuntimeFields::publish` AND completed at least one coalesced
    // run-loop presentation turn before stamping `firstFrameMs` (avoids the
    // fake `coreReadyMs + 0.1ms` measurement before `nsh-engine` commits).
    let publish_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < publish_deadline {
        if ui::runtime_fields::FIRST_READY_PUBLISHED.load(std::sync::atomic::Ordering::Acquire) {
            break;
        }
        wait_run_loop_once(&app, Duration::from_millis(2));
    }
    let first_publish_ms = process_start.elapsed().as_secs_f64() * 1000.0;
    pump_run_loop(&app, Duration::from_millis(16));
    view.layoutSubtreeIfNeeded();
    view.displayIfNeeded();
    let first_frame_ms = process_start.elapsed().as_secs_f64() * 1000.0;
    if timings {
        eprintln!(
            "START_TIMING first_publish_ms={first_publish_ms:.2} first_frame_ms={first_frame_ms:.2}"
        );
    }
    if env::var_os("PEER_NSH_BENCH_STATS").is_some() {
        eprintln!(
            "PEER_NSH_BENCH_STATS first_publish_ms={first_publish_ms:.2} first_frame_ms={first_frame_ms:.2} remount_count={} decision_rpc_hops={}",
            ui::runtime_fields::FRAME_REMOUNT_COUNT.load(std::sync::atomic::Ordering::Relaxed),
            bridge
                .decision_rpc_hops
                .load(std::sync::atomic::Ordering::Relaxed),
        );
    }

    if env::var("PEER_NSH_PERF_PROBE").as_deref() == Ok("roster") && bridge.snapshot().ready {
        startup_probe::exercise(&app, &bridge);
    } else if env::var("PEER_NSH_PERF_PROBE").as_deref() == Ok("providers")
        && bridge.snapshot().ready
    {
        // Exercise normal settings hydration through the signed desktop.
        // Report aggregate availability only. Never submit a directory edit.
        bridge.send_ui_command(AppCommand::OpenSettingsSection(
            crate::rpc::SettingsSection::Providers,
        ));
        bridge.send_ui_command(AppCommand::RefreshSettings);
        for _ in 0..100 {
            pump_run_loop(&app, Duration::from_millis(50));
            if bridge.snapshot().edits.catalog.is_some() {
                break;
            }
        }
    } else if env::var("PEER_NSH_PERF_PROBE").as_deref() == Ok("onboarding_fresh")
        && bridge.snapshot().ready
    {
        startup_probe::exercise_onboarding_fresh(&app, &bridge);
    }
    let idle_hold_secs = env::var("PEER_NSH_IDLE_HOLD_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(0);
    if idle_hold_secs > 0 {
        if env::var_os("PEER_NSH_MOTION_PROBE").is_some() {
            bridge.send_ui_command(AppCommand::SetWorkPanelOpen(false));
            pump_run_loop(&app, Duration::from_millis(550));
            for cmd in [
                AppCommand::SetUsageModalOpen(true),
                AppCommand::SetUsageModalOpen(false),
                AppCommand::SetWorkPanelOpen(true),
                AppCommand::SetWorkPanelOpen(false),
                AppCommand::SetCapturePopover(CapturePopoverMode::RuntimeCapsule),
                AppCommand::SetCapturePopover(CapturePopoverMode::None),
            ] {
                let before = ui::motion::counters().0;
                let label = format!("{cmd:?}");
                bridge.send_ui_command(cmd);
                pump_run_loop(&app, Duration::from_millis(450));
                let (started, active) = ui::motion::counters();
                eprintln!(
                    "motion probe {label} started={} active={active}",
                    started - before
                );
            }
        }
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
    #[cfg(all(feature = "local-daily", not(feature = "local-acceptance")))]
    let continuation = bridge.matter_continuation_negotiated();
    #[cfg(not(all(feature = "local-daily", not(feature = "local-acceptance"))))]
    let continuation = false;
    let report = json!({
        "mode": "perf_probe",
        "matterContinuationNegotiated": continuation,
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
        "activeViewMode": format!("{:?}", snap.active_view_mode),
        "onboardingCompleted": snap.settings_state.onboarding_completed,
        "syncRuntimeQuotas": snap.settings_state.sync_runtime_quotas,
        "readyBrainCount": crate::state::onboarding_gate::ready_brain_count(&snap),
        "providerCount": snap.providers.len(),
        "providerRows": snap.providers.iter().map(|p| p.model_entries.len()).sum::<usize>(),
        "directoryActions": snap.edits.catalog.as_ref()
            .filter(|_| !snap.edits.uncertain)
            .map(|catalog| &catalog.actions),
        "localOllamaProbed": snap.local_ollama.is_some(),
        "discoveredProjectCount": snap.discovered_projects.items.len(),
        "coreReadyMs": (core_ready_ms * 100.0).round() / 100.0,
        "firstFrameMs": (first_frame_ms * 100.0).round() / 100.0,
        "idleHoldSecs": idle_hold_secs,
        "motionCounters":ui::motion::counters(),
        "lastError": snap.last_error,
    });
    if let Ok(text) = serde_json::to_string_pretty(&report) {
        if let Some(out_file) = env::var_os("PEER_NSH_PERF_OUT").map(PathBuf::from) {
            let _ = fs::write(out_file, format!("{text}\n"));
        }
        println!("{text}");
    }

    surface.stop();
    // Exercise the same last-client idle admission as application termination.
    bridge.shutdown_blocking(
        env::var_os("PEER_NSH_PERF_PROBE").as_deref() != Some(std::ffi::OsStr::new("quit")),
        Duration::from_secs(5),
    );
    if env::var_os("PEER_NSH_MOTION_PROBE").is_some() {
        eprintln!("motion after stop active={}", ui::motion::counters().1);
    }
    if visible || focused || active || !snap.connected {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

mod composer_capture;
mod regression_capture;
mod scrubber_capture;
mod startup_probe;
pub(crate) use regression_capture::r45_usage_activity_fixture;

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
    let boot = matches!(
        env::var("PEER_NSH_CAPTURE_SUITE").as_deref(),
        Ok("startup"
            | "startup-glass"
            | "startup-glass-probe"
            | "startup-glass-texture"
            | "startup-error-centered")
    );
    if env::var("PEER_NSH_CAPTURE_SUITE").as_deref() == Ok("startup-error-centered") {
        bridge.update_snapshot(|s| {
            s.locale = "zh-CN".into();
            s.last_error = Some("暂时无法连接本地服务，请稍后重试。".into());
        });
    }
    let rail_order = scrubber_capture::order();
    if !boot && rail_order.is_none() {
        bridge.start_core_worker();
    }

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
    if let Some(order) = rail_order {
        let host = scrubber_capture::Host {
            app: &app,
            window: &window,
            glass: &glass,
            view: &view,
            dir: capture_dir,
            bridge: &bridge,
        };
        host.prepare();
        surface.load(platform::App::Rust(ui::root()));
        host.run(order);
        surface.stop();
        return ExitCode::SUCCESS;
    }
    surface.load(platform::App::Rust(ui::root()));

    // Opt-in isolated offscreen observation. Keep the same monotonic stderr
    // timeline as the worker's request/response and the engine's layout marks.
    if env::var_os("PEER_NSH_READ_TRACE").is_some()
        && env::var("PEER_NSH_PRESERVE_LIVE_DATA").as_deref() == Ok("1")
        && env::var("PEER_NSH_CAPTURE_SUITE").as_deref() == Ok("wave6")
    {
        let dark = env::var("PEER_NSH_READ_TRACE").as_deref() == Ok("dark");
        let theme = if dark {
            FrostTheme::Obsidian
        } else {
            FrostTheme::Paper
        };
        bridge.send_ui_command(AppCommand::SetTheme(theme));
        surface.set_appearance(if dark {
            platform::Appearance::Dark
        } else {
            platform::Appearance::Light
        });
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline && !bridge.snapshot().ready {
            pump_run_loop(&app, Duration::from_millis(8));
        }
        let mut edited = false;
        for (name, delay) in [
            ("handoff", 50),
            ("edit", 120),
            ("reading", 550),
            ("settled", 1800),
        ] {
            pump_run_loop(&app, Duration::from_millis(delay));
            assert!(!window.isVisible() && !window.isKeyWindow() && !app.isActive());
            let file = capture_dir.join(format!("read-{name}-2x.png"));
            eprintln!("first-read sample {name}");
            autoreleasepool(|_| capture_retina_png(&view, theme, &file))
                .expect("offscreen first read");
            if !edited {
                edited = composer_capture::operate(&view, &window, "queue-draft");
                eprintln!("first-read native-draft {edited}");
            }
        }
    }

    // Wait up to 8s for LocalCoreClient bootstrap + initial render commit.
    let ready_deadline = Instant::now() + Duration::from_secs(8);
    while !boot && Instant::now() < ready_deadline {
        pump_run_loop(&app, Duration::from_millis(60));
        let live = bridge.snapshot();
        // The underlying workspace policy is loaded just after bootstrap.
        // Freeze a presentation only after the same draft guard as the UI
        // can evaluate the registered workspaces. Never synthesize access.
        if live.ready
            && live.bots.iter().all(|b| {
                b.profile.registration_id.is_none()
                    || crate::state::send_check::Origin::capture(&live, &b.workspace_id).is_some()
            })
        {
            break;
        }
    }

    let capture_suite = env::var("PEER_NSH_CAPTURE_SUITE").unwrap_or_default();
    let follow = capture_suite == "follow-system";
    let privacy = capture_suite == "privacy-guide";
    let regression = regression_capture::shots(&capture_suite);
    let scenes = regression.is_some();
    let actions = capture_suite == "message-actions";
    let unlock = capture_suite == "queue-unlock";
    let surfaces = capture_suite == "surfaces";
    let wb = capture_suite == "workbench";
    let proof = capture_suite == "settings-proof";
    let usage_proof = capture_suite == "usage-proof";
    let is_real_parity = usage_proof || capture_suite.eq_ignore_ascii_case("real-parity");
    let glass_probe = capture_suite == "glass-probe";
    let composer = capture_suite == "composer" || glass_probe;
    let is_wave2 = composer || capture_suite.eq_ignore_ascii_case("wave2");
    let is_wave3 = capture_suite.eq_ignore_ascii_case("wave3");
    let is_wave4 = proof || capture_suite.eq_ignore_ascii_case("wave4");
    let is_wave5 = capture_suite.eq_ignore_ascii_case("wave5");
    let is_wave6 = capture_suite.eq_ignore_ascii_case("wave6");
    // Fixed examples are presentation data. Keep live, multi-step, and unseeded
    // captures on their own path so later Core reads cannot erase a sample.
    let fixed_wave = (is_wave2 && !composer)
        || is_wave3
        || (is_wave4 && !proof)
        || (is_wave6 && env::var_os("PEER_NSH_PRESERVE_LIVE_DATA").is_none());

    // Hydrate rich verification scene (preserving live Core connection/generation/PID metadata).
    let mut capture_matter = None;
    if follow {
        surface.set_appearance(platform::Appearance::System);
        bridge.send_ui_command(AppCommand::OpenSettingsSection(SettingsSection::Appearance));
        pump_run_loop(&app, Duration::from_millis(300));
    } else if privacy {
        bridge.update_snapshot(apply_wave5_verification_fixture);
        pump_run_loop(&app, Duration::from_millis(250));
    } else if scenes {
        let mut scene = bridge.snapshot();
        assert!(scene.ready && scene.connected && bridge.is_embedded_capture());
        if capture_suite == "r32-bot-drawer-roster-live" {
            // This scene must be backed by a pre-seeded isolated Core, never by prepare_roster.
            let ws = scene
                .bots
                .iter()
                .find(|b| !b.is_global() && b.display_name() == "Live golden path")
                .expect("isolated roster fixture")
                .workspace_id
                .clone();
            // The drawer normally requests a new observation when the catalog
            // generation changes. In a frozen capture there is no drawer yet.
            let until = Instant::now() + Duration::from_secs(45);
            let mut requested = None;
            loop {
                pump_run_loop(&app, Duration::from_millis(100));
                scene = bridge.snapshot();
                let owner = (scene.generation, scene.runtime_directory.revision);
                if scene.connected && scene.runtime_catalog.loaded && requested != Some(owner) {
                    requested = Some(owner);
                    bridge.send_worker_command(AppCommand::BotRoster(ws.clone(), None));
                }
                if scene.subagent_rosters.get(&ws).is_some_and(|state| {
                    !state.unconfirmed
                        && state.data["items"].as_array().is_some_and(|rows| {
                            !rows.is_empty()
                                && rows.iter().all(|r| {
                                    r["runtimeInstanceId"]
                                        .as_str()
                                        .and_then(|id| scene.runtime_catalog.roster_engine(id))
                                        .is_some()
                                })
                        })
                }) {
                    break;
                }
                assert!(
                    Instant::now() < until,
                    "Core roster and catalog did not hydrate"
                );
            }
            let idx = scene
                .bots
                .iter()
                .position(|b| b.workspace_id == ws)
                .unwrap();
            scene.bots.swap(1, idx);
        } else {
            regression_capture::prepare(&mut scene, capture_dir, &capture_suite);
        }
        regression_capture::prepare_queues(&bridge, &scene, &capture_suite);
        bridge.install_capture_scene(scene);
        pump_run_loop(&app, Duration::from_millis(250));
        bridge.send_ui_command(AppCommand::SetWorkPanelOpen(true));
    } else if actions {
        let mut scene = bridge.snapshot();
        composer_capture::prepare_actions(&mut scene, capture_dir);
        bridge.install_capture_scene(scene);
        pump_run_loop(&app, Duration::from_millis(250));
        bridge.send_ui_command(AppCommand::SetWorkPanelOpen(true));
    } else if unlock {
        let ws = bridge
            .snapshot()
            .bots
            .iter()
            .find(|b| !b.is_global())
            .expect("isolated queue fixture")
            .workspace_id
            .clone();
        bridge.send_ui_command(AppCommand::SelectWorkspace(ws.clone()));
        bridge.send_worker_command(AppCommand::RequestConversation {
            workspace_id: ws.clone(),
            before: None,
        });
        bridge.send_worker_command(AppCommand::RequestProjection(ws));
    } else if surfaces {
        let until = Instant::now() + Duration::from_secs(14);
        loop {
            pump_run_loop(&app, Duration::from_millis(150));
            let s = bridge.snapshot();
            if s.ready
                && !s.groups.is_empty()
                && !s.automations.routines.is_empty()
                && !s.capabilities.installed_skills.is_empty()
                && !s.remote_access.unavailable
            {
                break;
            }
            assert!(Instant::now() < until, "Missing live surface seed");
        }
    } else if wb {
        let snap = bridge.snapshot();
        let bot = snap
            .bots
            .iter()
            .find(|b| !b.is_global())
            .expect("isolated project fixture");
        bridge.send_ui_command(AppCommand::SelectWorkspace(bot.workspace_id.clone()));
        bridge.send_worker_command(AppCommand::RequestProjection(bot.workspace_id.clone()));
        bridge.send_ui_command(AppCommand::SetRightPanelRoute(RightPanelRoute::Workbench(
            crate::ui::workbench::WorkbenchTabId::Files,
        )));
        let until = Instant::now() + Duration::from_secs(12);
        loop {
            pump_run_loop(&app, Duration::from_millis(100));
            let s = bridge.snapshot();
            if let Some(w) = s.workbench_workspaces.get(&bot.workspace_id) {
                let files = w.dir_entries.len();
                let changes = w.git_changes.as_ref().map_or(0, |g| g.files.len());
                eprintln!("workbench files={files} changes={changes}");
                assert!(files > 0 && changes > 0 && !w.pages.is_empty());
                if let Some(m) = s
                    .projections
                    .get(&bot.workspace_id)
                    .and_then(|p| p.items.first())
                {
                    if capture_matter.is_none() {
                        capture_matter = Some(m.matter_id.clone());
                        bridge.send_worker_command(AppCommand::LoadMatterDetail {
                            workspace_id: bot.workspace_id.clone(),
                            matter_id: m.matter_id.clone(),
                        });
                    }
                    if let Some(detail) = s.matter_details.get(&m.matter_id) {
                        assert!(detail.activities.len() >= 2 && !detail.spec_markdown.is_empty());
                        break;
                    }
                }
            }
            assert!(Instant::now() < until, "workbench hydration timeout");
        }
    } else if is_real_parity {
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
    } else if fixed_wave {
        let mut scene = bridge.snapshot();
        if is_wave2 {
            apply_wave2_verification_fixture(&mut scene);
        } else if is_wave3 {
            apply_wave3_verification_fixture(&mut scene);
        } else if is_wave4 {
            apply_wave4_verification_fixture(&mut scene);
            crate::ui::settings::prepare_frozen_preference_controls(&mut scene);
        } else {
            apply_wave5_verification_fixture(&mut scene);
        }
        bridge.install_capture_scene(scene);
        bridge.send_ui_command(AppCommand::SetWorkPanelOpen(true));
        pump_run_loop(&app, Duration::from_millis(320));
    } else if is_wave6 {
        bridge.send_ui_command(AppCommand::SetWorkPanelOpen(true));
        pump_run_loop(&app, Duration::from_millis(320));
    } else if is_wave5 {
        bridge.update_snapshot(apply_wave5_downloading_fixture);
        bridge.send_ui_command(AppCommand::SetWorkPanelOpen(true));
        pump_run_loop(&app, Duration::from_millis(320));
    } else if proof {
        bridge.update_snapshot(apply_wave4_verification_fixture);
        bridge.send_ui_command(AppCommand::SetWorkPanelOpen(true));
        pump_run_loop(&app, Duration::from_millis(320));
    } else if composer {
        bridge.update_snapshot(|s| composer_capture::prepare(s, false, capture_dir));
        bridge.send_ui_command(AppCommand::SetWorkPanelOpen(true));
        pump_run_loop(&app, Duration::from_millis(300));
    } else if !boot && bridge.snapshot().bots.len() < 2 {
        bridge.update_snapshot(apply_wave1_verification_fixture);
        bridge.send_ui_command(AppCommand::SetWorkPanelOpen(true));
        pump_run_loop(&app, Duration::from_millis(250));
    }

    let specs: Vec<ShotSpec> = if follow {
        [("explicit", "explicit-2x.png"), ("system", "system-2x.png")]
            .into_iter()
            .map(|(key, file)| ShotSpec {
                key,
                file,
                theme: FrostTheme::Paper,
                select_bot_idx: None,
                mode: ShellViewMode::SettingsCenter,
                settings_section: Some(SettingsSection::Appearance),
                select_group: None,
                popover: CapturePopoverMode::None,
                right_route: None,
                bot_drawer_open: false,
            })
            .collect()
    } else if privacy {
        [
            ("recheckPaper", "recheck-paper-2x.png", FrostTheme::Paper),
            ("guidePaper", "guide-paper-2x.png", FrostTheme::Paper),
            (
                "recheckDark",
                "recheck-obsidian-2x.png",
                FrostTheme::Obsidian,
            ),
            ("guideDark", "guide-obsidian-2x.png", FrostTheme::Obsidian),
        ]
        .into_iter()
        .map(|(key, file, theme)| ShotSpec {
            key,
            file,
            theme,
            select_bot_idx: None,
            mode: ShellViewMode::SettingsCenter,
            settings_section: Some(SettingsSection::Rules),
            select_group: None,
            popover: CapturePopoverMode::None,
            right_route: None,
            bot_drawer_open: false,
        })
        .collect()
    } else if let Some(shots) = regression {
        shots
    } else if actions {
        [
            ("actionsPaper", "actions-paper-2x.png", FrostTheme::Paper),
            (
                "actionsObsidian",
                "actions-obsidian-2x.png",
                FrostTheme::Obsidian,
            ),
        ]
        .into_iter()
        .map(|(key, file, theme)| ShotSpec {
            key,
            file,
            theme,
            select_bot_idx: Some(1),
            mode: ShellViewMode::Main,
            settings_section: None,
            select_group: None,
            popover: CapturePopoverMode::None,
            right_route: None,
            bot_drawer_open: false,
        })
        .collect()
    } else if unlock {
        let idx = bridge
            .snapshot()
            .bots
            .iter()
            .position(|b| !b.is_global())
            .unwrap();
        [
            (
                "blocked",
                "queue-effect-unknown-blocked-paper-2x.png",
                FrostTheme::Paper,
            ),
            (
                "unlock",
                "queue-effect-unknown-unlock-paper-2x.png",
                FrostTheme::Paper,
            ),
            (
                "unlockDark",
                "queue-effect-unknown-unlock-obsidian-2x.png",
                FrostTheme::Obsidian,
            ),
        ]
        .into_iter()
        .map(|(key, file, theme)| ShotSpec {
            key,
            file,
            theme,
            select_bot_idx: Some(idx),
            mode: ShellViewMode::Main,
            settings_section: None,
            select_group: None,
            popover: CapturePopoverMode::None,
            right_route: None,
            bot_drawer_open: false,
        })
        .collect()
    } else if surfaces {
        use SettingsSection::*;
        let idx = bridge
            .snapshot()
            .bots
            .iter()
            .position(|b| !b.is_global())
            .unwrap();
        [
            ("drawer", "bot-drawer-paper-2x.png", None),
            ("drawerDark", "bot-drawer-obsidian-2x.png", None),
            ("automations", "automations-paper-2x.png", None),
            ("capabilities", "capabilities-paper-2x.png", None),
            ("group", "group-chat-paper-2x.png", None),
            ("onboarding", "onboarding-paper-2x.png", None),
            ("search", "search-paper-2x.png", None),
            ("tray", "tray-paper-2x.png", None),
            (
                "general",
                "settings-general-autosave-paper-2x.png",
                Some(General),
            ),
            (
                "appearanceDark",
                "settings-appearance-autosave-obsidian-2x.png",
                Some(Appearance),
            ),
            (
                "securityDark",
                "settings-security-permissions-obsidian-2x.png",
                Some(Rules),
            ),
            ("pins", "roster-pinned-grid-paper-2x.png", None),
            ("pinsDark", "roster-pinned-grid-obsidian-2x.png", None),
            ("queue", "queue-blocker-banner-paper-2x.png", None),
            ("memory", "settings-memory-paper-2x.png", Some(Instructions)),
            ("security", "settings-security-paper-2x.png", Some(Rules)),
            ("remote", "settings-remote-paper-2x.png", Some(Remote)),
            ("updates", "settings-updates-paper-2x.png", Some(Updates)),
        ]
        .into_iter()
        .map(|(key, file, settings_section)| ShotSpec {
            key,
            file,
            settings_section,
            mode: ShellViewMode::Main,
            theme: if key.ends_with("Dark") {
                FrostTheme::Obsidian
            } else {
                FrostTheme::Paper
            },
            select_group: None,
            select_bot_idx: (key != "group").then_some(idx),
            popover: if key == "tray" {
                CapturePopoverMode::TrayPopover
            } else {
                CapturePopoverMode::None
            },
            right_route: None,
            bot_drawer_open: key.starts_with("drawer"),
        })
        .collect()
    } else if wb {
        use crate::ui::workbench::WorkbenchTabId::{Changes, Files};
        use FrostTheme::{Obsidian, Paper};
        [
            ("filesPaper", "files-paper-2x.png", Paper, Files),
            ("filesObsidian", "files-obsidian-2x.png", Obsidian, Files),
            ("changesPaper", "changes-paper-2x.png", Paper, Changes),
            ("widePaper", "wide-paper-2x.png", Paper, Files),
            ("wideObsidian", "wide-obsidian-2x.png", Obsidian, Files),
            ("restored", "restored-paper-2x.png", Paper, Files),
            ("matterPaper", "matter-paper-2x.png", Paper, Files),
            ("matterWide", "matter-wide-obsidian-2x.png", Obsidian, Files),
            (
                "matterRestore",
                "matter-restored-obsidian-2x.png",
                Obsidian,
                Files,
            ),
        ]
        .into_iter()
        .map(|(key, file, theme, tab)| ShotSpec {
            key,
            file,
            theme,
            mode: ShellViewMode::Main,
            select_group: None,
            select_bot_idx: None,
            popover: CapturePopoverMode::None,
            right_route: Some(if key.starts_with("matter") {
                RightPanelRoute::MatterDetail(capture_matter.clone().unwrap())
            } else {
                RightPanelRoute::Workbench(tab)
            }),
            settings_section: None,
            bot_drawer_open: false,
        })
        .collect()
    } else if boot {
        [
            ("startupPaper", "startup-paper-2x.png", FrostTheme::Paper),
            (
                "startupObsidian",
                "startup-obsidian-2x.png",
                FrostTheme::Obsidian,
            ),
        ]
        .into_iter()
        .map(|(key, file, theme)| ShotSpec {
            key,
            file,
            theme,
            mode: ShellViewMode::Main,
            select_group: None,
            select_bot_idx: None,
            popover: CapturePopoverMode::None,
            right_route: None,
            settings_section: None,
            bot_drawer_open: false,
        })
        .collect()
    } else if proof || usage_proof {
        composer_capture::settings_specs(usage_proof)
    } else if composer {
        use FrostTheme::{Obsidian, Paper};
        [
            ("focusPaper", "focus-paper-2x.png", Paper),
            ("focusObsidian", "focus-obsidian-2x.png", Obsidian),
            ("pickerPaper", "picker-paper-2x.png", Paper),
            ("pickerObsidian", "picker-obsidian-2x.png", Obsidian),
            ("groupPaper", "group-paper-2x.png", Paper),
            ("groupObsidian", "group-obsidian-2x.png", Obsidian),
            ("imagesPaper", "images-paper-2x.png", Paper),
            ("previewPaper", "preview-paper-2x.png", Paper),
            ("imagesObsidian", "images-obsidian-2x.png", Obsidian),
            ("previewObsidian", "preview-obsidian-2x.png", Obsidian),
        ]
        .into_iter()
        .map(|(key, file, theme)| ShotSpec {
            key,
            file,
            theme,
            mode: ShellViewMode::Main,
            select_group: key.starts_with("group").then_some("grp-v020-train"),
            select_bot_idx: Some(0),
            popover: if key.starts_with("picker") {
                CapturePopoverMode::RuntimeCapsule
            } else {
                CapturePopoverMode::None
            },
            right_route: None,
            settings_section: None,
            bot_drawer_open: false,
        })
        .collect()
    } else if is_real_parity {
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
    let mut incomplete_preset = false;

    for spec in &specs {
        if surfaces {
            bridge.send_ui_command(AppCommand::SetAutomationsOpen(spec.key == "automations"));
            bridge.send_ui_command(AppCommand::SetCapabilitiesOpen(spec.key == "capabilities"));
            bridge.send_ui_command(AppCommand::SetSearchModalOpen(spec.key == "search"));
            bridge.send_ui_command(AppCommand::SetOnboardingModalOpen(spec.key == "onboarding"));
            if spec.key == "group" {
                let id = bridge.snapshot().groups[0].meta.id.clone();
                bridge.send_ui_command(AppCommand::SelectGroup(id.clone()));
                bridge.send_worker_command(AppCommand::RequestGroupWindow {
                    group_chat_id: id,
                    before_cursor: None,
                });
            }
        }
        if glass_probe && !spec.key.starts_with("picker") {
            continue;
        }
        if proof && spec.key.starts_with("routing") {
            bridge.update_snapshot(|s| {
                let mut demo = s.clone();
                composer_capture::prepare(&mut demo, false, capture_dir);
                s.runtime_catalog = demo.runtime_catalog;
                s.model_routing.primary = crate::rpc::RuntimeBinding {
                    kind: "codex".into(),
                    instance_id: Some("local:codex".into()),
                    model: Some("gpt-6.3-astra".into()),
                    effort: Some("medium".into()),
                    ..Default::default()
                };
            });
            pump_run_loop(&app, Duration::from_millis(300));
        }
        if usage_proof {
            bridge.send_ui_command(AppCommand::SetUsageModalOpen(
                spec.settings_section.is_none(),
            ));
        }
        if composer && spec.key.starts_with("picker") {
            bridge.update_snapshot(|s| composer_capture::prepare(s, false, capture_dir));
            pump_run_loop(&app, Duration::from_millis(300));
        }
        if composer && spec.key.starts_with("images") {
            bridge.update_snapshot(|s| composer_capture::prepare(s, true, capture_dir));
        }
        if is_wave5 {
            if spec.settings_section == Some(SettingsSection::Updates) {
                bridge.update_snapshot(apply_wave5_verification_fixture);
            } else {
                bridge.update_snapshot(apply_wave5_downloading_fixture);
            }
        }
        if follow {
            let system_dark = crate::platform::system_dark(false);
            let explicit = spec.key == "explicit";
            let want = if explicit { !system_dark } else { system_dark };
            let label = if !explicit {
                "跟随系统"
            } else if want {
                "深色 Obsidian"
            } else {
                "浅色 Paper"
            };
            // Connection does not imply settings.readForEdit has landed.
            // Wait for the native control, then measure a single activation.
            let until = Instant::now() + Duration::from_secs(10);
            while !composer_capture::has_control(&view, label) {
                assert!(
                    Instant::now() < until,
                    "missing preference control: {label}"
                );
                pump_run_loop(&app, Duration::from_millis(16));
            }
            let before = Instant::now();
            assert!(
                composer_capture::operate(&view, &window, label),
                "control did not accept the press: {label}"
            );
            let dark = |v: &NSView| v.effectiveAppearance().name().to_string().contains("Dark");
            // Wait solely for the first NSH transaction to cross the render thread.
            let content = view.subviews().objectAtIndex(0);
            while dark(&content) != want && before.elapsed() < Duration::from_secs(1) {
                pump_run_loop(&app, Duration::from_millis(2));
            }
            let native = window.effectiveAppearance().name().to_string();
            eprintln!(
                "click={label} root={} systemDark={system_dark} host={native} material={} firstObservedMs={}",
                content.effectiveAppearance().name(),
                glass.effectiveAppearance().name(),
                before.elapsed().as_millis()
            );
            assert_eq!(dark(&content), want);
            if !explicit {
                assert_eq!(native.contains("Dark"), want);
                assert_eq!(dark(&glass), want);
            }
        } else {
            if let Some(sec) = spec.settings_section {
                bridge.send_ui_command(AppCommand::OpenSettingsSection(sec));
            } else {
                bridge.send_ui_command(AppCommand::SetViewMode(spec.mode));
                if let Some(gid) = spec.select_group {
                    bridge.send_ui_command(AppCommand::SelectGroup(gid.to_owned()));
                } else if let Some(idx) = spec.select_bot_idx {
                    if scenes || fixed_wave {
                        if let Some(bot) = bridge.presentation_snapshot().bots.get(idx) {
                            bridge.send_ui_command(AppCommand::SelectWorkspace(
                                bot.workspace_id.clone(),
                            ));
                        }
                    } else {
                        bridge.send_ui_command(AppCommand::SelectBot(idx));
                    }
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
        }
        pump_run_loop(&app, Duration::from_millis(550));
        if follow {
            assert_eq!(
                view.subviews()
                    .objectAtIndex(0)
                    .effectiveAppearance()
                    .name()
                    .to_string()
                    .contains("Dark"),
                crate::platform::system_dark(false) != (spec.key == "explicit")
            );
        }
        if unlock {
            // Verification runs automatically. Capture must never authorize a retry.
            let until = Instant::now() + Duration::from_secs(10);
            loop {
                pump_run_loop(&app, Duration::from_millis(150));
                let s = bridge.presentation_snapshot();
                let ws = &s.bots[spec.select_bot_idx.unwrap()].workspace_id;
                let notice = s.conversations.get(ws).and_then(|c| c.delivery.as_ref());
                if notice.is_some_and(|n| {
                    matches!(
                        n.action,
                        Some(crate::state::delivery::Recovery::Reconcile { .. })
                    ) && n.confirmation.is_some()
                        && !n.busy
                }) {
                    eprintln!("{} {:?}", spec.key, notice);
                    pump_run_loop(&app, Duration::from_millis(350));
                    break;
                }
                assert!(
                    Instant::now() < until,
                    "queue capture: {notice:?} {:?}",
                    s.command_error
                );
            }
        }
        if surfaces {
            for _ in 0..5 {
                pump_run_loop(&app, Duration::from_millis(175));
            }
            if matches!(spec.key, "queue" | "pins" | "pinsDark" | "securityDark") {
                let s = bridge.presentation_snapshot();
                let bot = &s.bots[spec.select_bot_idx.unwrap()];
                if spec.key == "queue" {
                    let thread = &s.conversations[&bot.workspace_id];
                    assert_eq!(
                        thread.delivery.as_ref().and_then(|n| n.action.as_ref()),
                        Some(&crate::state::delivery::Recovery::Activate),
                        "missing disabled host reason: {:?}",
                        thread.delivery
                    );
                }
                if spec.key == "securityDark" {
                    assert!(
                        s.bots
                            .iter()
                            .all(|b| s.access_revisions.contains_key(&b.workspace_id))
                    );
                }
                if spec.key.starts_with("pins") {
                    assert!(s.pin_order.contains(&bot.roster_key()));
                }
            }
            if spec.key == "memory" {
                let until = Instant::now() + Duration::from_secs(12);
                loop {
                    let s = bridge.snapshot();
                    if s.bots
                        .iter()
                        .any(|b| b.is_global() && s.bot_memories.contains_key(&b.workspace_id))
                    {
                        pump_run_loop(&app, Duration::from_millis(400));
                        break;
                    }
                    assert!(Instant::now() < until, "Missing global memory readback");
                    pump_run_loop(&app, Duration::from_millis(150));
                }
            }
            eprintln!(
                "{} glass={}",
                spec.key,
                composer_capture::glass_count(&view)
            );
        }
        if boot || glass_probe || actions || privacy || scenes || surfaces {
            // Embedded AppView leaves its host window and app untouched. Match
            // the standalone launcher's AppKit appearance for native materials.
            let name = if spec.theme.is_dark() {
                "NSAppearanceNameDarkAqua"
            } else {
                "NSAppearanceNameAqua"
            };
            let appearance = platform::objc2_app_kit::NSAppearance::appearanceNamed(
                &platform::objc2_foundation::NSString::from_str(name),
            )
            .expect("AppKit Aqua appearance");
            app.setAppearance(Some(&appearance));
            window.setAppearance(Some(&appearance));
            view.setAppearance(Some(&appearance));
            pump_run_loop(&app, Duration::from_millis(350));
            let appearance = view.effectiveAppearance();
            eprintln!("{}: AppKit appearance={}", spec.key, appearance.name());
            assert_eq!(
                appearance.name().to_string().contains("Dark"),
                spec.theme.is_dark()
            );
        }
        if spec.key == "matterPaper"
            || (spec.key == "paper" && capture_suite == "r29-matter-narrow-spec-expanded")
        {
            assert!(composer_capture::operate(&view, &window, "任务说明"));
            pump_run_loop(&app, Duration::from_millis(320));
        }
        if matches!(
            spec.key,
            "widePaper" | "restored" | "matterWide" | "matterRestore"
        ) {
            let label = if matches!(spec.key, "widePaper" | "matterWide") {
                "展开为全宽"
            } else {
                "还原分栏"
            };
            assert!(composer_capture::operate(&view, &window, label));
            pump_run_loop(&app, Duration::from_millis(480));
        }
        if usage_proof && spec.key.starts_with("trend") {
            let selected = composer_capture::operate(&view, &window, "本月");
            pump_run_loop(&app, Duration::from_millis(350));
            assert!(selected);
            eprintln!("{} month={selected}", spec.key);
            pump_run_loop(&app, Duration::from_millis(260));
        }
        if proof && spec.key.starts_with("routing") {
            let pressed = composer_capture::operate(&view, &window, "gpt-6.3-astra · 中");
            eprintln!("{}: primary={pressed}", spec.key);
            assert!(pressed);
            pump_run_loop(&app, Duration::from_millis(500));
        }
        if composer && (spec.key.starts_with("focus") || spec.key.starts_with("preview")) {
            let target = if spec.key.starts_with("focus") {
                "focus"
            } else if spec.theme.is_dark() {
                "color file.png"
            } else {
                "bitmap.png"
            };
            let pressed = composer_capture::operate(&view, &window, target);
            eprintln!("{}: {target}={pressed}", spec.key);
            assert!(pressed);
            pump_run_loop(&app, Duration::from_millis(550));
        }
        if glass_probe {
            let count = composer_capture::glass_count(&view);
            eprintln!("{}: NSGlassEffectView count={count}", spec.key);
            assert!(count > 0);
        }
        if privacy {
            let label = if spec.key.starts_with("guide") {
                "浮窗引导"
            } else {
                "立即复检"
            };
            assert!(composer_capture::operate(&view, &window, label), "{label}");
            pump_run_loop(&app, Duration::from_millis(430));
            assert!(!bridge.snapshot().os_permissions.prompted_os_dialog);
            eprintln!(
                "{} {label} {:?}",
                spec.key,
                bridge.snapshot().os_permissions.fda_state
            );
        }
        if boot {
            let count = composer_capture::glass_count(&view);
            eprintln!("{} startup glass={count}", spec.key);
        }
        let trace_scene = matches!(
            capture_suite.as_str(),
            "process-waterfall" | "process-wide-canvas"
        );
        let trace_wide = capture_suite == "process-wide-canvas";
        if scenes {
            if capture_suite == "r45-native-matter-wide-expanded"
                || (spec.key == "paper"
                    && matches!(
                        capture_suite.as_str(),
                        "r29-matter-wide-dual" | "r28-matter-detail-collab-wide"
                    ))
            {
                assert!(composer_capture::operate(&view, &window, "展开为全宽"));
                pump_run_loop(&app, Duration::from_millis(500));
            }
            if capture_suite == "tahoe-fast-mode-routing" {
                // Theme changes preserve open settings. Open the two nested
                // menus only on the initial frame, then verify both captures.
                if spec.key == "paper" {
                    assert!(composer_capture::operate(&view, &window, "默认与备选"));
                    pump_run_loop(&app, Duration::from_millis(450));
                    assert!(composer_capture::operate(&view, &window, "GPT-5.4 · 高"));
                    pump_run_loop(&app, Duration::from_millis(400));
                }
            }
            if capture_suite == "fenced-worktree-confirm-modal" {
                assert!(composer_capture::operate(&view, &window, "解除记录"));
                pump_run_loop(&app, Duration::from_millis(350));
            }
            if capture_suite == "tahoe-runtime-unready-guide" {
                assert!(composer_capture::operate(&view, &window, "Pi"));
            }
            if capture_suite == "tahoe-workpanel-expanded" {
                assert!(composer_capture::operate(&view, &window, "展开为全宽"));
            }
            if capture_suite == "tahoe-processing-multiline" {
                assert!(composer_capture::operate(&view, &window, "multiline-draft"));
            }
            if capture_suite == "composer-busy-queue"
                || capture_suite == "r45g-mainchat-queued-tray"
            {
                assert!(composer_capture::operate(&view, &window, "queue-draft"));
            }
            if trace_scene {
                let initial = spec.theme.toggle();
                bridge.send_ui_command(AppCommand::SetTheme(initial));
                bridge.update_snapshot(|s| s.column_widths = Some([240, 332]));
                pump_run_loop(&app, Duration::from_millis(300));
                assert!(composer_capture::operate(
                    &view,
                    &window,
                    "29 步 · 196.4s · 2 处异常 · 查看过程记录"
                ));
                pump_run_loop(&app, Duration::from_millis(250));
                bridge.send_ui_command(AppCommand::SetTheme(spec.theme));
                pump_run_loop(&app, Duration::from_millis(300));
                bridge.update_snapshot(|s| s.column_widths = Some([240, 392]));
                pump_run_loop(&app, Duration::from_millis(350));
                assert_eq!(bridge.snapshot().column_widths, Some([240, 392]));
                eprintln!(
                    "mounted trace wide={trace_wide} {:?} -> {:?} width 332 -> 392",
                    initial, spec.theme
                );
                if trace_wide {
                    assert!(composer_capture::operate(&view, &window, "展开过程记录"));
                    pump_run_loop(&app, Duration::from_millis(220));
                }
                if trace_wide {
                    assert!(composer_capture::operate(&view, &window, "读取 1"));
                }
            }
            if capture_suite == "r25-usage" && spec.key == "paper"
                || capture_suite.starts_with("r32-usage")
            {
                assert!(composer_capture::operate(&view, &window, "近 5 小时"));
            }
            if capture_suite == "r25-timeline" && spec.key == "paper" {
                assert!(composer_capture::operate(
                    &view,
                    &window,
                    "4 步 · 查看过程记录"
                ));
            }
            if capture_suite == "r23-process" {
                assert!(composer_capture::operate(
                    &view,
                    &window,
                    "5 步 · 1 处异常 · 查看过程记录"
                ));
            }
            if capture_suite == "process-panel" {
                for label in ["12 步 · 3.5s · 2 处异常 · 查看过程记录", "命令 1"] {
                    assert!(composer_capture::operate(&view, &window, label), "{label}");
                    pump_run_loop(&app, Duration::from_millis(180));
                }
            }
            if matches!(
                capture_suite.as_str(),
                "r25-quota"
                    | "quota-masonry"
                    | "r23-quota-refresh"
                    | "tahoe-usage-loading"
                    | "tahoe-usage-antigravity-stats"
            ) {
                bridge.send_ui_command(AppCommand::SetUsageModalOpen(true));
                if capture_suite == "tahoe-usage-antigravity-stats" {
                    pump_run_loop(&app, Duration::from_millis(850));
                    assert!(composer_capture::operate(
                        &view,
                        &window,
                        "Antigravity · 查看"
                    ));
                    pump_run_loop(&app, Duration::from_millis(750));
                }
            }
            if matches!(
                capture_suite.as_str(),
                "r23-chat"
                    | "r25-omp"
                    | "r29-engine-install-spinner"
                    | "r26-engine-install-live"
                    | "engines-add"
                    | "composer-telemetry"
                    | "composer-live-telemetry"
            ) {
                let label = if matches!(
                    capture_suite.as_str(),
                    "engines-add"
                        | "r25-omp"
                        | "r29-engine-install-spinner"
                        | "r26-engine-install-live"
                ) {
                    "添加"
                } else {
                    "上下文用量"
                };
                assert!(composer_capture::operate(&view, &window, label), "{label}");
                if capture_suite == "r26-engine-install-live" {
                    pump_run_loop(&app, Duration::from_millis(300));
                    composer_capture::operate(&view, &window, "安装日志");
                }
            }
            pump_run_loop(&app, Duration::from_millis(400));
            eprintln!(
                "{} glass={}",
                spec.key,
                composer_capture::glass_count(&view)
            );
        }
        if actions {
            for label in ["引用回复", "复制", "详情"] {
                assert!(composer_capture::operate(&view, &window, label), "{label}");
                pump_run_loop(&app, Duration::from_millis(160));
            }
            eprintln!(
                "{} glass={}",
                spec.key,
                composer_capture::glass_count(&view)
            );
        }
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
        let backdrop = if follow && crate::platform::system_dark(false) != (spec.key == "explicit")
        {
            FrostTheme::Obsidian
        } else {
            spec.theme
        };
        let (w, h) = match autoreleasepool(|_| capture_retina_png(&view, backdrop, &out_path)) {
            Ok(dims) => dims,
            Err(err) => {
                eprintln!("{} capture failed: {err}", spec.key);
                surface.stop();
                bridge.shutdown_blocking(true, Duration::from_secs(5));
                return ExitCode::FAILURE;
            }
        };
        if capture_suite == "r41-scrubber-search-active"
            && !scrubber_capture::check_preset(&out_path, spec.theme)
        {
            eprintln!("{}: incomplete preset search pixels", spec.key);
            incomplete_preset = true;
        }
        if capture_suite == "tahoe-workpanel-expanded" {
            assert!(composer_capture::operate(&view, &window, "还原分栏"));
            pump_run_loop(&app, Duration::from_millis(250));
        }
        if trace_scene {
            if trace_wide {
                assert!(composer_capture::operate(&view, &window, "关闭宽画布"));
                pump_run_loop(&app, Duration::from_millis(220));
            }
            assert!(composer_capture::operate(&view, &window, "返回工作现场"));
            pump_run_loop(&app, Duration::from_millis(200));
        }
        if capture_suite == "process-panel" {
            for label in ["命令 1", "返回工作现场"] {
                assert!(composer_capture::operate(&view, &window, label), "{label}");
                pump_run_loop(&app, Duration::from_millis(180));
            }
        }
        if composer && spec.key.starts_with("preview") {
            assert!(composer_capture::operate(&view, &window, "关闭预览"));
            pump_run_loop(&app, Duration::from_millis(150));
        }
        if privacy && spec.key.starts_with("guide") {
            assert!(composer_capture::operate(&view, &window, "关闭引导浮窗"));
            pump_run_loop(&app, Duration::from_millis(140));
        }
        if matches!(
            capture_suite.as_str(),
            "engines-add" | "r25-omp" | "r29-engine-install-spinner" | "r26-engine-install-live"
        ) {
            composer_capture::operate(&view, &window, "取消");
            pump_run_loop(&app, Duration::from_millis(150));
        }
        if matches!(
            capture_suite.as_str(),
            "r25-quota"
                | "quota-masonry"
                | "r23-quota-refresh"
                | "tahoe-usage-loading"
                | "tahoe-usage-antigravity-stats"
        ) {
            bridge.send_ui_command(AppCommand::SetUsageModalOpen(false));
            pump_run_loop(&app, Duration::from_millis(150));
        }
        if actions {
            composer_capture::operate(&view, &window, "详情");
            pump_run_loop(&app, Duration::from_millis(1650));
        }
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
    if incomplete_preset {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

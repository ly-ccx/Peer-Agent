//! macOS NSH v0.10.1 launcher:
//! - Interactive mode: Window Model v2 via `nsh_platform_macos::run_app`.
//! - Silent offscreen capture / smoke mode (`PEER_NSH_CAPTURE_DIR` or `--smoke`):
//!   `NSApplicationActivationPolicy::Prohibited` + unshown `NSWindow`
//!   (`windowVisible == false && windowFocused == false && !app.isActive()`),
//!   rendering lossless 2x Retina PNGs (`2560x1720`) for Paper & Obsidian themes.

use crate::{
    state::{AppCommand, RuntimeBridge},
    ui::{self, theme::FrostTheme},
};
use nsh_platform_macos::{
    self as platform,
    objc2::{AnyThread, MainThreadMarker, MainThreadOnly, rc::autoreleasepool, runtime::AnyObject},
    objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSAutoresizingMaskOptions,
        NSBackingStoreType, NSBitmapImageFileType, NSBitmapImageRep, NSBitmapImageRepPropertyKey,
        NSColor, NSDeviceRGBColorSpace, NSEventMask, NSView, NSVisualEffectBlendingMode,
        NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindow,
        NSWindowStyleMask, NSWindowTitleVisibility,
    },
    objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSDictionary, NSPoint, NSRect, NSSize},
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

pub fn run() -> ExitCode {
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

fn pump_run_loop(app: &NSApplication, duration: Duration) {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        autoreleasepool(|_| {
            let until = NSDate::dateWithTimeIntervalSinceNow(0.015);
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

    // Ensure Paper theme is active and freshly committed.
    bridge.send_ui_command(AppCommand::SetTheme(FrostTheme::Paper));
    surface.set_appearance(platform::Appearance::Light);
    pump_run_loop(&app, Duration::from_millis(450));

    let paper_visible = window.isVisible();
    let paper_focused = window.isKeyWindow();
    let paper_active = app.isActive();
    if paper_visible || paper_focused || paper_active {
        eprintln!(
            "SILENT INVARIANT VIOLATED (Paper): visible={paper_visible} focused={paper_focused} active={paper_active}"
        );
        surface.stop();
        bridge.shutdown_blocking(true, Duration::from_secs(5));
        return ExitCode::FAILURE;
    }

    let paper_path = capture_dir.join("wave0-paper-2x.png");
    let (paper_w, paper_h) = match capture_retina_png(&view, &paper_path) {
        Ok(dims) => dims,
        Err(err) => {
            eprintln!("Paper capture failed: {err}");
            surface.stop();
            bridge.shutdown_blocking(true, Duration::from_secs(5));
            return ExitCode::FAILURE;
        }
    };

    // Switch to Obsidian theme and capture 2x Retina PNG.
    bridge.send_ui_command(AppCommand::SetTheme(FrostTheme::Obsidian));
    surface.set_appearance(platform::Appearance::Dark);
    pump_run_loop(&app, Duration::from_millis(450));

    let obs_visible = window.isVisible();
    let obs_focused = window.isKeyWindow();
    let obs_active = app.isActive();
    if obs_visible || obs_focused || obs_active {
        eprintln!(
            "SILENT INVARIANT VIOLATED (Obsidian): visible={obs_visible} focused={obs_focused} active={obs_active}"
        );
        surface.stop();
        bridge.shutdown_blocking(true, Duration::from_secs(5));
        return ExitCode::FAILURE;
    }

    let obsidian_path = capture_dir.join("wave0-obsidian-2x.png");
    let (obs_w, obs_h) = match capture_retina_png(&view, &obsidian_path) {
        Ok(dims) => dims,
        Err(err) => {
            eprintln!("Obsidian capture failed: {err}");
            surface.stop();
            bridge.shutdown_blocking(true, Duration::from_secs(5));
            return ExitCode::FAILURE;
        }
    };

    let snap = bridge.snapshot();
    let report = json!({
        "windowVisible": paper_visible || obs_visible,
        "windowFocused": paper_focused || obs_focused,
        "appActive": paper_active || obs_active,
        "activationPolicy": "Prohibited",
        "connected": snap.connected,
        "generation": snap.generation,
        "serverVersion": snap.server_version,
        "daemonPid": snap.daemon_pid,
        "botCount": snap.bots.len(),
        "shots": {
            "paper": { "path": paper_path.to_string_lossy(), "width": paper_w, "height": paper_h },
            "obsidian": { "path": obsidian_path.to_string_lossy(), "width": obs_w, "height": obs_h }
        }
    });

    if let Ok(text) = serde_json::to_string_pretty(&report) {
        let _ = fs::write(capture_dir.join("capture-report.json"), format!("{text}\n"));
        println!("{text}");
    }

    surface.stop();
    bridge.shutdown_blocking(true, Duration::from_secs(5));
    ExitCode::SUCCESS
}

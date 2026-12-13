use super::probe;
use crate::views as ui;
use nsh_platform_macos::{
    self as platform,
    objc2::{AnyThread, MainThreadMarker, MainThreadOnly, rc::autoreleasepool, runtime::AnyObject},
    objc2_app_kit::*,
    objc2_foundation::*,
};
use serde_json::json;
use std::{
    env,
    io::BufRead,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

fn capture(view: &NSView, name: &str) {
    let bounds = view.bounds();
    view.layoutSubtreeIfNeeded();
    view.displayIfNeeded();
    let rep = view.bitmapImageRepForCachingDisplayInRect(bounds).unwrap();
    let rep = if rep.pixelsWide() == 2560 {
        rep
    } else {
        // Request a 2x backing store on 1x CI displays. AppKit draws into
        // this bitmap at the requested resolution without scaling a screenshot.
        let bitmap = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(), std::ptr::null_mut(),2560,1720,8,4,true,false,NSDeviceRGBColorSpace,0,0
            ).unwrap()
        };
        bitmap.setSize(bounds.size);
        bitmap
    };
    view.cacheDisplayInRect_toBitmapImageRep(bounds, &rep);
    let (nodes, labels) = probe::stats(view);
    let props = NSDictionary::<NSBitmapImageRepPropertyKey, AnyObject>::new();
    // Empty options request a lossless PNG from the actual backing bitmap.
    let data =
        unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &props) }
            .unwrap();
    std::fs::write(format!("{name}.png"), data.to_vec()).unwrap();
    println!(
        "{}",
        json!({"windowVisible":view.window().unwrap().isVisible(),"windowFocused":view.window().unwrap().isKeyWindow(),"nodes":nodes,"axLabels":labels,"shot":name,"width":rep.pixelsWide(),"height":rep.pixelsHigh()})
    );
}
pub fn run() {
    let visible = crate::core_rpc::interactive();

    let origin = Instant::now();
    let phase = |name: &str| {
        if !visible {
            println!(
                "{}",
                json!({"startup":name,"sinceRunMs":origin.elapsed().as_secs_f64()*1000.})
            );
        }
    };
    phase("beforeAppKit");
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(if visible {
        NSApplicationActivationPolicy::Regular
    } else {
        NSApplicationActivationPolicy::Prohibited
    });
    app.finishLaunching();
    phase("applicationLaunched");
    let [width, height] = crate::companion_store::get(|s| s.window_size);
    let size = NSSize::new(width as f64, height as f64);
    // The main thread retains this window for the lifetime of the embedded AppView.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(60., 60.), size),
            NSWindowStyleMask::Titled
                | NSWindowStyleMask::Resizable
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::FullSizeContentView
                | NSWindowStyleMask::Miniaturizable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setContentMinSize(NSSize::new(960., 640.));
    window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    window.setTitlebarAppearsTransparent(true);
    window.setMovableByWindowBackground(true);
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
            size: (width as i32, height as i32),
            appearance: platform::Appearance::Light,
            background: !visible,
            ..Default::default()
        },
    );
    let view = surface.view();
    view.setFrame(glass.bounds());
    view.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    glass.addSubview(&view);
    phase("surfaceCreated");
    if !visible {
        assert!(!window.isVisible() && !window.isKeyWindow() && !app.isActive());
    }
    crate::session::start();
    surface.load(platform::App::Rust(ui::root()));
    phase("surfaceLoaded");
    if visible {
        window.center();
        window.makeKeyAndOrderFront(None)
    }
    let (tx, rx) = mpsc::channel();
    if !visible && !crate::core_rpc::smoke() {
        thread::spawn(move || {
            for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    return;
                }
                dispatch2::DispatchQueue::main().exec_async(|| {});
            }
            let _ = tx.send("quit".into());
            dispatch2::DispatchQueue::main().exec_async(|| {});
        });
    }
    let start = Instant::now();
    let mut ready = false;
    let mut sampling = None::<Instant>;
    let mut max_gap = Duration::ZERO;
    loop {
        if visible && !window.isVisible() {
            break;
        }
        if !visible {
            assert!(!window.isVisible() && !window.isKeyWindow() && !app.isActive());
            if start.elapsed() > Duration::from_secs(240) {
                break;
            }
        }
        let quit = autoreleasepool(|_| {
            if let Some(t) = sampling.as_mut() {
                max_gap = max_gap.max(t.elapsed());
                *t = Instant::now();
            }
            let until = NSDate::dateWithTimeIntervalSinceNow(if sampling.is_some() {
                0.001
            } else if ready {
                240.
            } else {
                0.02
            });
            if visible {
                if let Some(event) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
                    NSEventMask::Any,
                    Some(&until),
                    unsafe { NSDefaultRunLoopMode },
                    true,
                ) {
                    if event.r#type() == NSEventType::KeyDown
                        && event
                            .modifierFlags()
                            .contains(NSEventModifierFlags::Command)
                        && matches!(event.keyCode(), 12 | 13)
                    {
                        return true;
                    }
                    app.sendEvent(&event)
                }
                app.updateWindows();
            } else {
                NSRunLoop::currentRunLoop()
                    .runMode_beforeDate(unsafe { NSDefaultRunLoopMode }, &until);
            }
            if !ready && ui::ready() && probe::mounted(&view) {
                probe::neutral_focus(&view);
                view.layoutSubtreeIfNeeded();
                view.displayIfNeeded();
                println!(
                    "{}",
                    json!({"ready":true,"windowVisible":window.isVisible(),"windowFocused":window.isKeyWindow(),"nodes":probe::stats(&view).0,"trafficLights":window.standardWindowButton(NSWindowButton::CloseButton).is_some()})
                );
                ready = true;
                if crate::core_rpc::smoke() {
                    return true;
                }
            }
            while let Ok(command) = rx.try_recv() {
                match command.as_str() {
                    "quit" => return true,
                    "local-file" if env::args().any(|v| v == "--lab") => {
                        assert!(probe::local_navigation(&view))
                    }
                    "monitor" => {
                        sampling = Some(Instant::now());
                        max_gap = Duration::ZERO;
                        println!("monitor started");
                    }
                    "gap" => {
                        sampling = None;
                        println!("{}", json!({"maxGapMs":max_gap.as_secs_f64()*1000.}));
                    }
                    "frame" => {
                        view.layoutSubtreeIfNeeded();
                        let rect = view.bounds();
                        let bitmap = view.bitmapImageRepForCachingDisplayInRect(rect).unwrap();
                        view.cacheDisplayInRect_toBitmapImageRep(rect, &bitmap);
                        println!(
                            "{}",
                            json!({"frameWidth":bitmap.pixelsWide(),"nodes":probe::stats(&view).0})
                        );
                    }
                    "tab" | "backtab" | "esc" => probe::key(&window, &command),
                    "audit" => probe::audit(&view),
                    "erase" => probe::test(&window, &view, &command),
                    _ if command.starts_with("replace ")
                        || command.starts_with("insert ")
                        || command.starts_with("preedit ") =>
                    {
                        probe::test(&window, &view, &command)
                    }
                    "stats" => println!(
                        "{}",
                        json!({"nodes":probe::stats(&view).0,"windowVisible":window.isVisible(),"windowFocused":window.isKeyWindow()})
                    ),
                    "mark" | "commit" | "shift" | "enter" | "inspect" => {
                        probe::test(&window, &view, &command)
                    }
                    "paper" | "obsidian" | "paper-matter" | "obsidian-matter" | "stress"
                    | "streaming" | "end-list" => capture(&view, &command),
                    _ if command.starts_with("shot-")
                        && command
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '-') =>
                    {
                        probe::neutral_focus(&view);
                        capture(&view, &command)
                    }
                    _ => ui::command(command),
                }
            }
            false
        });
        if quit {
            break;
        }
    }
    let size = view.bounds().size;
    if let Err(err) = crate::companion_store::update(|st| {
        st.window_size = [size.width as u32, size.height as u32]
    }) {
        eprintln!("window state: {err}")
    }
    surface.stop();
    window.close();
}

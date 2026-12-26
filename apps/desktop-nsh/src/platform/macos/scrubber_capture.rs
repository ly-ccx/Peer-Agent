//! Prohibited-only local input. Keep the legacy preset separate: a pre-opened
//! field must never be counted as a successful coordinate hit.
use super::*;
use platform::{
    objc2::rc::Retained,
    objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType, NSTextField, NSTextView},
    objc2_foundation::{NSProcessInfo, NSString},
};

pub(super) fn order() -> Option<[FrostTheme; 2]> {
    use FrostTheme::{Obsidian, Paper};
    match env::var("PEER_NSH_CAPTURE_SUITE").ok()?.as_str() {
        "r41-scrubber-coordinate" => Some([Paper, Obsidian]),
        "r41-scrubber-coordinate-reverse" => Some([Obsidian, Paper]),
        _ => None,
    }
}

pub(super) struct Host<'a> {
    pub app: &'a NSApplication,
    pub window: &'a NSWindow,
    pub glass: &'a NSView,
    pub view: &'a NSView,
    pub dir: &'a Path,
    pub bridge: &'a RuntimeBridge,
}

// Coordinates below are for the r41 1280 x 860 scene at 2x. The search
// starts at the tail, then jumps to prompt 1. Prompt 14 remains marked.
struct Frame {
    dark: bool,
    bitmap: Retained<NSBitmapImageRep>,
}
impl Frame {
    fn load(file: &Path, dark: bool) -> Self {
        let data = NSData::with_bytes(&fs::read(file).unwrap());
        let bitmap = NSBitmapImageRep::imageRepWithData(&data).expect("read saved frame");
        assert_eq!(
            (bitmap.pixelsWide(), bitmap.pixelsHigh()),
            (RETINA_WIDTH, RETINA_HEIGHT)
        );
        Self { dark, bitmap }
    }
    fn ink(&self, x: isize, y: isize) -> bool {
        let red = self.bitmap.colorAtX_y(x, y).unwrap().redComponent();
        if self.dark { red > 0.47 } else { red < 0.59 }
    }
    fn glyphs(&self, left: isize, right: isize, y: isize) -> Vec<usize> {
        let mut runs = vec![];
        let mut was = false;
        for x in left..right {
            let ink = (y..y + 26).any(|v| self.ink(x, v));
            if ink {
                if !was {
                    runs.push(0);
                }
                *runs.last_mut().unwrap() += 1;
            }
            was = ink;
        }
        runs
    }
    fn marker(&self, y: isize) -> bool {
        let color = self.bitmap.colorAtX_y(1786, y).unwrap();
        color.blueComponent() - color.redComponent() > 0.29
    }
    fn search(&self) -> bool {
        let count = self.glyphs(1492, 1541, 147);
        matches!(count.as_slice(), [6 | 7, 6, 11])
            && self.glyphs(1198, 1262, 147) == [11, 7, 13, 11, 8]
    }
    fn current(&self, top: bool) -> bool {
        let y = if top { 728 } else { 1124 };
        self.ink(1769, y) && self.ink(1801, y)
    }
    fn theme(&self) -> bool {
        let red = self.bitmap.colorAtX_y(1520, 122).unwrap().redComponent();
        if self.dark { red < 0.3 } else { red > 0.8 }
    }
}

pub(super) fn check_preset(file: &Path, theme: FrostTheme) -> bool {
    let f = Frame::load(file, theme.is_dark());
    f.theme() && f.search() && (720..1130).any(|y| f.marker(y))
}

impl Host<'_> {
    // Bootstrap in a separate owner. The displayed copy never has a worker,
    // so selection, theme changes and conversation replacement cannot persist.
    pub(super) fn prepare(&self) {
        self.hidden();
        let source = RuntimeBridge::new_isolated();
        source.set_embedded_capture(true);
        source.start_core_worker();
        let deadline = Instant::now() + Duration::from_secs(30);
        while !source.snapshot().ready && Instant::now() < deadline {
            wait_run_loop_once(self.app, Duration::from_millis(16));
        }
        let mut scene = source.snapshot();
        source.shutdown_blocking(true, Duration::from_secs(5));
        assert!(
            source.is_shutdown_done() && scene.connected && scene.ready && scene.bots.len() == 1,
            "expected fresh isolated Core"
        );
        let ws = scene.bots[0].workspace_id.clone();
        let cid = scene
            .main_runtime_conversation_id(&ws)
            .unwrap_or_else(|| scene.bots[0].logical_conversation_id.clone());
        regression_capture::prepare_r41_scrubber(&mut scene);
        scene
            .conversations
            .get_mut(&ws)
            .unwrap()
            .logical_conversation_id = cid;
        self.bridge.update_snapshot(|s| *s = scene);
    }
    fn hidden(&self) {
        assert_eq!(
            self.app.activationPolicy(),
            NSApplicationActivationPolicy::Prohibited
        );
        assert!(!self.window.isVisible() && !self.window.isKeyWindow() && !self.app.isActive());
    }
    fn pointer(&self, kind: NSEventType, x: f64, y: f64) {
        self.hidden();
        let point = NSPoint::new(x, 860. - y);
        assert!(self.glass.hitTest(point).is_some());
        let root = self.view.subviews().objectAtIndex(0);
        let event=NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind,point,NSEventModifierFlags::empty(),NSProcessInfo::processInfo().systemUptime(),
            self.window.windowNumber(),None,0,if kind==NSEventType::MouseMoved{0}else{1},1.).unwrap();
        if kind == NSEventType::MouseMoved {
            root.mouseMoved(&event)
        } else if kind == NSEventType::LeftMouseDown {
            root.mouseDown(&event)
        } else {
            root.mouseUp(&event)
        }
    }
    fn field(&self) -> Option<Retained<NSTextField>> {
        self.glass
            .hitTest(NSPoint::new(630., 780.))?
            .downcast()
            .ok()
    }
    fn click(&self, x: f64, y: f64) {
        for k in [
            NSEventType::MouseMoved,
            NSEventType::LeftMouseDown,
            NSEventType::LeftMouseUp,
        ] {
            self.pointer(k, x, y);
        }
        self.pointer(NSEventType::MouseMoved, 530., 245.);
    }
    fn input(&self) {
        self.hidden();
        let field = self.field().expect("coordinate input not mounted");
        assert!(field.stringValue().length() == 0);
        assert!(self.window.makeFirstResponder(Some(&field)));
        let editor = field
            .currentEditor()
            .unwrap()
            .downcast::<NSTextView>()
            .unwrap();
        editor.setString(&NSString::from_str("Frost"));
        editor.didChangeText();
    }
    fn observe(&self, theme: FrostTheme, stage: &str, accept: impl Fn(&Frame) -> bool) {
        let key = if theme.is_dark() { "obsidian" } else { "paper" };
        let start = Instant::now();
        let version = self.bridge.snapshot_version();
        for i in 0.. {
            wait_run_loop_once(self.app, Duration::from_millis(16));
            self.hidden();
            let path = self.dir.join(format!("{key}-{stage}-{i:03}.png"));
            let matched = autoreleasepool(|_| {
                capture_retina_png(self.view, theme, &path).unwrap();
                let frame = Frame::load(&path, theme.is_dark());
                frame.theme() && accept(&frame)
            });
            assert_eq!(
                self.bridge.snapshot_version(),
                version,
                "presentation changed during {stage}"
            );
            eprintln!(
                "rail {key} {stage} frame={i} version={version} match={matched} {:?}",
                start.elapsed()
            );
            assert!(
                start.elapsed() < Duration::from_secs(15),
                "no visible {stage} in budget"
            );
            if matched {
                return;
            }
        }
    }
    pub(super) fn run(&self, order: [FrostTheme; 2]) {
        self.hidden();
        let initial = self.bridge.snapshot();
        let ws = &initial.bots[0].workspace_id;
        let original = &initial.conversations[ws].logical_conversation_id;
        assert!(!original.is_empty());
        for theme in order {
            self.bridge.send_ui_command(AppCommand::SetTheme(theme));
            let active = |frame: &Frame| {
                frame.search()
                    && frame.current(true)
                    && frame.marker(1014)
                    && frame.glyphs(1180, 1575, 241).len() > 10
            };
            let closed = |frame: &Frame| {
                self.field().is_none() && !frame.search() && !(720..1130).any(|y| frame.marker(y))
            };
            self.observe(theme, "tail", |f| closed(f) && f.current(false));
            self.pointer(NSEventType::MouseMoved, 893., 452.);
            self.observe(theme, "hover", |f| {
                f.ink(1769, 904) && !f.current(false) && f.glyphs(1060, 1470, 882).len() > 8
            });
            self.pointer(NSEventType::MouseMoved, 530., 245.);
            self.observe(theme, "leave", |f| f.current(false));
            for round in ["first", "reentry"] {
                self.click(893., 315.);
                self.observe(theme, &format!("{round}-open"), |f| {
                    self.field().is_some() && !f.search()
                });
                self.input();
                self.observe(theme, round, active);
                if round == "first" {
                    self.click(893., 315.);
                    self.observe(theme, "close", closed);
                }
            }
            let version = self.bridge.snapshot_version();
            self.bridge.update_snapshot(|s| {
                s.conversations.get_mut(ws).unwrap().messages[47]
                    .content
                    .push('!')
            });
            assert!(self.bridge.snapshot_version() > version);
            let now = self.bridge.presentation_snapshot();
            let thread = &now.conversations[ws];
            assert!(thread.logical_conversation_id == *original && thread.messages.len() == 48);
            assert_eq!(
                thread
                    .messages
                    .iter()
                    .filter(|m| m.content.contains("Frost"))
                    .count(),
                4
            );
            self.observe(theme, "refresh", |f| {
                active(f) && f.glyphs(1160, 1260, 1444).len() >= 4
            });
            // A logical change correctly clears search but may preserve the
            // viewport. Follow the real back-to-bottom button first.
            self.click(596., 728.);
            self.observe(theme, "follow", |f| {
                f.current(false) && f.search() && f.marker(904)
            });
            self.bridge.update_snapshot(|s| {
                s.conversations.get_mut(ws).unwrap().logical_conversation_id =
                    "coordinate-other".into()
            });
            self.observe(theme, "switch", |frame| {
                closed(frame) && frame.current(false)
            });
            self.bridge.update_snapshot(|s| {
                s.conversations
                    .insert(ws.clone(), initial.conversations[ws].clone());
            });
        }
        self.hidden();
        let report = json!({"activationPolicy":"Prohibited","windowVisible":self.window.isVisible(),
            "windowFocused":self.window.isKeyWindow(),"appActive":self.app.isActive(),
            "input":"local-coordinate","rows":48,"firstDark":order[0].is_dark()});
        fs::write(self.dir.join("capture-report.json"), report.to_string()).unwrap();
    }
}

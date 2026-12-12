//! Process-local AppKit events only. Never synthesize global keys or read the system pasteboard.
use nsh_platform_macos::{
    objc2::{Message, msg_send, rc::Retained},
    objc2_app_kit::*,
    objc2_foundation::*,
};
use serde_json::json;

fn editor(view: &NSView) -> Option<Retained<NSTextView>> {
    if let Some(e) = view.downcast_ref::<NSTextView>() {
        return Some(e.retain());
    }
    view.subviews().iter().find_map(|v| editor(&v))
}
pub fn test(w: &NSWindow, view: &NSView, cmd: &str) {
    neutral_focus(view);
    let Some(e) = editor(view) else {
        println!("no editor");
        return;
    };
    let missing = NSRange::new(isize::MAX as usize, 0);
    match cmd {
        "mark" => {
            w.makeFirstResponder(Some(&e));
            // NSTextView implements NSTextInputClient. No IME or keyboard is activated.
            unsafe {
                let _: () = msg_send![&*e,setMarkedText:&*NSString::from_str("nihao"),selectedRange:NSRange::new(5,0),replacementRange:missing];
            }
        }
        "commit" => unsafe {
            let _: () =
                msg_send![&*e,insertText:&*NSString::from_str("你好"),replacementRange:missing];
        },
        "shift" | "enter" => {
            let flags = if cmd == "shift" {
                NSEventModifierFlags::Shift
            } else {
                NSEventModifierFlags::empty()
            };
            let cr = NSString::from_str("\r");
            let event=NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(NSEventType::KeyDown,NSPoint::ZERO,flags,NSProcessInfo::processInfo().systemUptime(),w.windowNumber(),None,&cr,&cr,false,36).unwrap();
            w.sendEvent(&event);
        }
        _ => {}
    }
    println!(
        "{}",
        json!({"ime":cmd,"marked":e.hasMarkedText(),"text":e.string().to_string(),"focusRing":e.focusRingType().0})
    );
}
pub fn stats(view: &NSView) -> (usize, usize) {
    let mut count = 1;
    let mut labels = usize::from(view.accessibilityLabel().is_some());
    for v in view.subviews().iter() {
        let (n, l) = stats(&v);
        count += n;
        labels += l;
    }
    (count, labels)
}
pub fn mounted(view: &NSView) -> bool {
    view.accessibilityLabel()
        .is_some_and(|s| s.to_string() == "Peer Desktop")
        || view.subviews().iter().any(|v| mounted(&v))
}
pub fn neutral_focus(view: &NSView) {
    if let Some(e) = editor(view) {
        e.setFocusRingType(NSFocusRingType::None)
    }
}

pub fn key(w: &NSWindow, cmd: &str) {
    let flags = if cmd == "backtab" {
        NSEventModifierFlags::Shift
    } else {
        NSEventModifierFlags::empty()
    };
    let (code, chars) = if cmd == "esc" {
        (53, "\x1b")
    } else {
        (48, "\t")
    };
    let key = NSString::from_str(chars);
    let event=NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(NSEventType::KeyDown,NSPoint::ZERO,flags,NSProcessInfo::processInfo().systemUptime(),w.windowNumber(),None,&key,&key,false,code).unwrap();
    w.sendEvent(&event);
}

// Force a navigation decision even when WebKit rejects location.href before
// calling its delegate. Only the test's own sacrificial file may be requested.
pub fn local_navigation(view: &NSView) -> bool {
    use nsh_platform_macos::objc2::runtime::{AnyClass, AnyObject};
    if let Some(class) = AnyClass::get(c"WKWebView")
        && view.isKindOfClass(class)
    {
        let path =
            std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join("forbidden.html");
        assert!(path.is_file() && std::env::args().any(|v| v == "--lab"));
        let url = NSURL::fileURLWithPath(&NSString::from_str(path.to_str().unwrap()));
        // SAFETY: public NSURLRequest and WKWebView API on the AppKit thread.
        unsafe {
            let request: Retained<AnyObject> =
                msg_send![AnyClass::get(c"NSURLRequest").unwrap(),requestWithURL:&*url];
            let _: Option<Retained<AnyObject>> = msg_send![view,loadRequest:&*request];
        }
        return true;
    }
    view.subviews().iter().any(|v| local_navigation(&v))
}

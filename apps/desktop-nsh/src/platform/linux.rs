//! Linux NSH v0.10.1 Window Model v2 launcher (GTK 4 + Pango, X11 & Wayland).

#![forbid(unsafe_code)]

use crate::{state::RuntimeBridge, ui};
use nsh_platform_linux as platform;
use std::{env, process::ExitCode, time::Duration};

pub fn run() -> ExitCode {
    let bridge = RuntimeBridge::global();
    bridge.start_core_worker();

    if env::args().any(|a| a == "--smoke") {
        let deadline = std::time::Instant::now() + Duration::from_secs(12);
        while !bridge.snapshot().ready && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        let snap = bridge.snapshot();
        println!(
            "{{\"platform\":\"linux\",\"connected\":{},\"botCount\":{},\"ready\":{}}}",
            snap.connected,
            snap.bots.len(),
            snap.ready
        );
        bridge.shutdown_blocking(true, Duration::from_secs(5));
        return if snap.connected && snap.ready {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }

    let options = platform::AppOptions {
        app_id: "com.peeragent.desktop".to_owned(),
        title: "Peer Agent".to_owned(),
        size: (1280, 860),
        ..platform::AppOptions::default()
    };

    let code = platform::run_app(platform::AppSource::Rust(ui::root()), options);
    bridge.shutdown_blocking(false, Duration::from_secs(3));
    ExitCode::from(code)
}

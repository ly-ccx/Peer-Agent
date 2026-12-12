use nsh_platform_windows::{AppOptions, AppSource, Root, run_app};

pub fn run() {
    let _ = run_app(
        AppSource::Rust(Root::of::<crate::views::Peer>()),
        AppOptions {
            app_id: "dev.peer.nsh.experiment".into(),
            title: "Peer Desktop".into(),
            size: (1280, 860),
            ..Default::default()
        },
    );
}

use nsh_platform_windows::{AppOptions, AppSource, run_app};

pub fn run() {
    let code = run_app(
        AppSource::Rust(crate::views::root()),
        AppOptions {
            app_id: "dev.peer.nsh.experiment".into(),
            title: "Peer Desktop".into(),
            size: (1280, 860),
            ..Default::default()
        },
        || {
            crate::session::stop();
            println!("Core reaped");
        },
    );
    assert_eq!(code, std::process::ExitCode::SUCCESS);
}

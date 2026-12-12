use nsh_platform_linux::{
    AppOptions, AppSource,
    gtk4::{gio, glib},
    run_app,
};

pub fn run() {
    let code = run_app(
        AppSource::Rust(crate::views::root()),
        AppOptions {
            app_id: "dev.peer.nsh.experiment".into(),
            title: "Peer Desktop".into(),
            size: (1280, 860),
            ..Default::default()
        },
    );
    assert_eq!(code, glib::ExitCode::SUCCESS);
}

// Called only after the asynchronous RPC and layout checks. Dispatch the
// standard NSH Ctrl+Q action on GTK's thread, outside the engine's view batch.
pub fn finish_smoke() {
    use gio::prelude::ActionGroupExt;
    glib::idle_add_once(|| {
        let app = gio::Application::default().expect("NSH GTK application");
        assert!(app.has_action("quit"));
        println!("NSH GTK quit action");
        app.activate_action("quit", None);
    });
}

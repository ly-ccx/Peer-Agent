mod companion_store;
mod composer;
mod core_rpc;
mod engines;
mod gate;
mod matter;
mod platform;
mod session;
mod state;
mod theme;
mod timeline;
mod usage;
mod views;
fn main() {
    if std::env::args().any(|v| v == "--mock-core") {
        return core_rpc::mock();
    }
    #[cfg(not(target_os = "macos"))]
    if std::env::args().any(|arg| arg == "--lab") {
        std::thread::spawn(|| {
            use std::io::BufRead;
            for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                if core_rpc::BUS
                    .0
                    .send_blocking(core_rpc::Wake::Command(line))
                    .is_err()
                {
                    break;
                }
            }
        });
    }
    session::start();
    platform::run();
    session::stop();
    println!("Core reaped");
    #[cfg(target_os = "linux")]
    if core_rpc::smoke() {
        println!("NSH GTK loop returned, Core reaped");
    }
}

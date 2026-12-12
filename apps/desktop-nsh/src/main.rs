mod core_rpc;
mod platform;
mod session;
mod state;
mod theme;
mod views;
fn main() {
    if std::env::args().any(|v| v == "--mock-core") {
        return core_rpc::mock();
    }
    session::start();
    platform::run();
    session::stop();
    #[cfg(target_os = "linux")]
    if core_rpc::smoke() {
        println!("NSH GTK loop returned, Core reaped");
    }
}

#![forbid(unsafe_code)]

use std::process::ExitCode;

fn main() -> ExitCode {
    peer_desktop_nsh::platform::run()
}

//! The same real PTY scenario also runs in the standalone native verification suite.
#![cfg(unix)]

use std::{path::Path, process::Command};

#[test]
fn matter_keyboard_routes_to_its_own_sqlite_thread_and_run() {
    let scratch = tempfile::tempdir().expect("isolated Frost PTY root");
    let driver =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/native-cli/tui_e2e_pty.py");
    let result = Command::new("python3")
        .arg(driver)
        .arg("--frost-only")
        .arg("--binary")
        .arg(env!("CARGO_BIN_EXE_peer-native"))
        .arg("--output")
        .arg(scratch.path())
        .output()
        .expect("start real PTY driver");
    assert!(
        result.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}

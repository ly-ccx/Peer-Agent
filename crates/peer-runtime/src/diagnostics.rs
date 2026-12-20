use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};

static STDERR_SUPPRESSED: AtomicBool = AtomicBool::new(false);

/// Suppress background diagnostics while a full-screen terminal owns the PTY.
pub fn set_stderr_suppressed(suppressed: bool) {
    STDERR_SUPPRESSED.store(suppressed, Ordering::SeqCst);
}

/// A diagnostic must never become a runtime failure when its reader goes away.
pub fn stderr_line(message: fmt::Arguments<'_>) {
    if !STDERR_SUPPRESSED.load(Ordering::SeqCst) {
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr().lock(), "{message}");
    }
}

#[test]
fn runtime_stderr_lifecycle() {
    // Isolate the process-wide flag and capture actual stderr without racing other tests.
    const CHILD: &str = "PEER_RUNTIME_STDERR_TEST_CHILD";
    if std::env::var_os(CHILD).is_some() {
        stderr_line(format_args!("before"));
        set_stderr_suppressed(true);
        stderr_line(format_args!("hidden"));
        set_stderr_suppressed(false);
        stderr_line(format_args!("after"));
        return;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "diagnostics::runtime_stderr_lifecycle",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stderr, b"before\nafter\n");
}

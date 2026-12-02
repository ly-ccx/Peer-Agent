use std::{fmt, io, io::Write};

/// A diagnostic must never become a runtime failure when its reader goes away.
pub fn stderr_line(message: fmt::Arguments<'_>) {
    let _ = writeln!(io::stderr().lock(), "{message}");
}

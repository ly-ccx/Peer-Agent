//! Fixed validation vocabulary shared by Shell preparation and POSIX framing.
use super::InputDiagnostic;
use serde_json::Value;

pub(crate) const TIMEOUT_DETAIL: &str = "`timeoutMs` must be an integer from 1 to 600000 milliseconds; omit it or use null for the 120000 ms default.";
const MAX_SHELL_COMMAND_BYTES: usize = 16_384;

pub(crate) const INVALID_TIMEOUT: InputDiagnostic = InputDiagnostic::new(
    "invalid_timeout",
    "timeout_out_of_range",
    "timeoutMs",
    TIMEOUT_DETAIL,
);
pub(crate) const INVALID_BACKGROUND: InputDiagnostic = InputDiagnostic::new(
    "invalid_background",
    "background_not_boolean",
    "background",
    "`background` must be a boolean. Omit it for foreground execution.",
);
pub(crate) const CWD_NOT_STRING: InputDiagnostic = InputDiagnostic::new(
    "invalid_cwd",
    "cwd_not_string",
    "cwd",
    "`cwd` must be a path string or null. Omit it to use the current directory.",
);
pub(crate) const CWD_UNAVAILABLE: InputDiagnostic = InputDiagnostic::new(
    "invalid_cwd",
    "cwd_unavailable",
    "cwd",
    "`cwd` must refer to an existing, accessible directory. Correct the path or omit it to use the current directory.",
);
pub(crate) const COMMAND_MISSING: InputDiagnostic = InputDiagnostic::new(
    "tool_arguments_invalid",
    "command_missing",
    "command",
    "`command` is required. Supply a single non-empty shell command string.",
);
pub(crate) const COMMAND_NOT_STRING: InputDiagnostic = InputDiagnostic::new(
    "tool_arguments_invalid",
    "command_not_string",
    "command",
    "`command` must be a string. Supply a single non-empty shell command string.",
);
pub(crate) const COMMAND_BLANK: InputDiagnostic = InputDiagnostic::new(
    "invalid_command",
    "command_blank",
    "command",
    "`command` is blank after trimming. Supply a single non-empty shell command string.",
);
pub(crate) const COMMAND_TOO_LARGE: InputDiagnostic = InputDiagnostic::new(
    "invalid_command",
    "command_too_large",
    "command",
    "Split the work into shorter batches or write and run a temporary script file.",
);
pub(crate) const COMMAND_CONTAINS_NUL: InputDiagnostic = InputDiagnostic::new(
    "invalid_command",
    "command_contains_nul",
    "command",
    "`command` contains a NUL character (U+0000), which is not allowed. Check argument construction and escaping.",
);

pub(crate) fn validate_command(command: &str) -> Result<&str, InputDiagnostic> {
    let command = command.trim();
    if command.is_empty() {
        return Err(COMMAND_BLANK);
    }
    if command.len() > MAX_SHELL_COMMAND_BYTES {
        return Err(COMMAND_TOO_LARGE.with_bytes(command.len(), MAX_SHELL_COMMAND_BYTES));
    }
    if command.contains('\0') {
        return Err(COMMAND_CONTAINS_NUL);
    }
    Ok(command)
}

pub(super) fn recorded(error: &Value) -> Option<InputDiagnostic> {
    let mut diagnostic = [
        INVALID_TIMEOUT,
        INVALID_BACKGROUND,
        CWD_NOT_STRING,
        CWD_UNAVAILABLE,
        COMMAND_MISSING,
        COMMAND_NOT_STRING,
        COMMAND_BLANK,
        COMMAND_TOO_LARGE,
        COMMAND_CONTAINS_NUL,
    ]
    .into_iter()
    .find(|diagnostic| diagnostic.matches_record(error))?;
    if diagnostic == COMMAND_TOO_LARGE {
        let observed = usize::try_from(error["observedBytes"].as_u64()?).ok()?;
        if observed <= MAX_SHELL_COMMAND_BYTES || error["limitBytes"] != MAX_SHELL_COMMAND_BYTES {
            return None;
        }
        diagnostic = diagnostic.with_bytes(observed, MAX_SHELL_COMMAND_BYTES);
    }
    Some(diagnostic)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_validation_uses_trimmed_utf8_byte_boundaries() {
        for valid in [
            "a".repeat(16_384),
            format!("{}a", "中".repeat(5_461)),
            r"echo \0".to_owned(),
        ] {
            let padded = format!("\u{3000} {valid} \n");
            assert_eq!(validate_command(&padded), Ok(valid.as_str()));
        }
        for (command, reason) in [
            ("".to_owned(), "command_blank"),
            ("\t\u{3000}\n".to_owned(), "command_blank"),
            ("echo\0secret".to_owned(), "command_contains_nul"),
            ("a".repeat(16_385), "command_too_large"),
            (format!(" {}aa\n", "中".repeat(5_461)), "command_too_large"),
        ] {
            let diagnostic = validate_command(&command).unwrap_err().tool_error();
            assert_eq!(diagnostic["code"], "invalid_command");
            assert_eq!(diagnostic["reasonCode"], reason);
            assert_eq!(diagnostic["field"], "command");
            if reason == "command_too_large" {
                assert_eq!(diagnostic["observedBytes"], 16_385);
                assert_eq!(diagnostic["limitBytes"], 16_384);
                assert_eq!(diagnostic["unit"], "trimmed UTF-8");
                let message = diagnostic["message"].as_str().unwrap();
                assert!(message.contains("16385 trimmed UTF-8 bytes"));
                assert!(message.contains("16384 bytes"));
                assert!(message.contains("batches") && message.contains("temporary script"));
            }
            assert!(!diagnostic.to_string().contains("secret"));
        }
    }
}

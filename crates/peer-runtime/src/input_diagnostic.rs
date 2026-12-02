//! Provider-owned validation facts, separate from policy errors and tool output.
use crate::capability::CapabilityError;
use serde_json::{Value, json};
use std::borrow::Cow;

pub(crate) mod shell;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputDiagnostic {
    pub code: &'static str,
    reason: &'static str,
    field: &'static str,
    message: &'static str,
    bytes: Option<(usize, usize)>,
}

impl InputDiagnostic {
    pub(crate) const fn new(
        code: &'static str,
        reason: &'static str,
        field: &'static str,
        message: &'static str,
    ) -> Self {
        Self {
            code,
            reason,
            field,
            message,
            bytes: None,
        }
    }

    pub(crate) fn with_bytes(mut self, observed: usize, limit: usize) -> Self {
        self.bytes = Some((observed, limit));
        self
    }

    pub fn reason_code(self) -> &'static str {
        self.reason
    }

    pub fn message(self) -> Cow<'static, str> {
        match self.bytes {
            Some((observed, limit)) => Cow::Owned(format!(
                "`command` is {observed} trimmed UTF-8 bytes. The limit is {limit} bytes. {}",
                self.message
            )),
            None => Cow::Borrowed(self.message),
        }
    }

    pub fn tool_error(self) -> Value {
        let mut error = json!({
            "code": self.code, "reasonCode": self.reason, "field": self.field,
            "message": self.message(), "recoverable": true,
        });
        if let Some((observed, limit)) = self.bytes {
            error["observedBytes"] = json!(observed);
            error["limitBytes"] = json!(limit);
            error["unit"] = json!("trimmed UTF-8");
        }
        error
    }

    /// Read only the known diagnostic identity and bounded numeric facts.
    /// History may contain arbitrary strings in the error message field.
    pub fn from_recorded_error(error: &Value) -> Option<Self> {
        if INVALID_ARGUMENTS.matches_record(error) {
            return Some(INVALID_ARGUMENTS);
        }
        shell::recorded(error).or_else(|| crate::providers::write_scope::recorded(error))
    }

    pub(crate) fn matches_record(self, error: &Value) -> bool {
        error["code"] == self.code
            && error["reasonCode"] == self.reason
            && error["field"] == self.field
    }

    /// Model-proposed invalid arguments are untrusted as a whole. The fixed
    /// preview retains the call pairing without keeping free-form input values.
    pub(crate) fn arguments_preview(self) -> Value {
        json!({"inputOmitted": true})
    }
}

const INVALID_ARGUMENTS: InputDiagnostic = InputDiagnostic::new(
    "tool_arguments_invalid",
    "arguments_shape_invalid",
    "arguments",
    "Supply a JSON object that matches the projected tool schema, including required fields and valid value types.",
);

/// The regular Provider API preserves existing stable code matching. Hosts
/// that can settle a pre-dispatch rejection also consume its typed diagnosis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrepareError {
    pub error: CapabilityError,
    pub input: Option<InputDiagnostic>,
}

impl From<CapabilityError> for PrepareError {
    fn from(error: CapabilityError) -> Self {
        let input = (error.0 == INVALID_ARGUMENTS.code).then_some(INVALID_ARGUMENTS);
        Self { error, input }
    }
}

impl From<InputDiagnostic> for PrepareError {
    fn from(input: InputDiagnostic) -> Self {
        Self {
            error: CapabilityError(input.code),
            input: Some(input),
        }
    }
}

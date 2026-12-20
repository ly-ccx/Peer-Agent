//! Provider-owned validation facts, separate from policy errors and tool output.
use crate::capability::CapabilityError;
use serde_json::{Value, json};
use std::borrow::Cow;

pub(crate) mod shell;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Measure {
    None,
    Utf8Bytes { observed: usize, limit: usize },
    Characters { observed: usize, limit: usize },
    Items { observed: usize, limit: usize },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputDiagnostic {
    pub code: &'static str,
    reason: &'static str,
    field: Cow<'static, str>,
    message: &'static str,
    measure: Measure,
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
            field: Cow::Borrowed(field),
            message,
            measure: Measure::None,
        }
    }

    pub(crate) fn with_field(mut self, field: impl Into<Cow<'static, str>>) -> Self {
        self.field = field.into();
        self
    }

    pub(crate) fn with_bytes(mut self, observed: usize, limit: usize) -> Self {
        self.measure = Measure::Utf8Bytes { observed, limit };
        self
    }

    pub(crate) fn with_chars(mut self, observed: usize, limit: usize) -> Self {
        self.measure = Measure::Characters { observed, limit };
        self
    }

    pub(crate) fn with_items(mut self, observed: usize, limit: usize) -> Self {
        self.measure = Measure::Items { observed, limit };
        self
    }

    pub fn reason_code(&self) -> &'static str {
        self.reason
    }

    pub fn message(&self) -> Cow<'static, str> {
        match self.measure {
            Measure::Utf8Bytes { observed, limit } => Cow::Owned(format!(
                "`command` is {observed} trimmed UTF-8 bytes. The limit is {limit} bytes. {}",
                self.message
            )),
            Measure::Characters { observed, limit } => Cow::Owned(format!(
                "`{}` is {observed} characters after trimming. The limit is {limit} characters. {}",
                self.field, self.message
            )),
            Measure::Items { observed, limit } => Cow::Owned(format!(
                "`{}` has {observed} items. The limit is {limit}. {}",
                self.field, self.message
            )),
            Measure::None => Cow::Borrowed(self.message),
        }
    }

    pub fn tool_error(&self) -> Value {
        let mut error = json!({
            "code": self.code, "reasonCode": self.reason, "field": self.field.as_ref(),
            "message": self.message(), "recoverable": true,
        });
        match self.measure {
            Measure::None => {}
            Measure::Utf8Bytes { observed, limit } => {
                error["observedBytes"] = json!(observed);
                error["limitBytes"] = json!(limit);
                error["unit"] = json!("trimmed UTF-8");
            }
            Measure::Characters { observed, limit } => {
                error["observedChars"] = json!(observed);
                error["limitChars"] = json!(limit);
                error["unit"] = json!("characters");
            }
            Measure::Items { observed, limit } => {
                error["observedCount"] = json!(observed);
                error["limitCount"] = json!(limit);
                error["unit"] = json!("count");
            }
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

    pub(crate) fn matches_record(&self, error: &Value) -> bool {
        error["code"] == self.code
            && error["reasonCode"] == self.reason
            && error["field"].as_str() == Some(self.field.as_ref())
    }

    /// Model-proposed invalid arguments are untrusted as a whole. The fixed
    /// preview retains the call pairing without keeping free-form input values.
    pub(crate) fn arguments_preview(&self) -> Value {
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
#[derive(Debug, Clone, PartialEq, Eq)]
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

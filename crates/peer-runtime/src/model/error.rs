use peer_protocol::UsageAmounts;
use serde_json::Value;
use std::sync::Arc;

/// A failed request may still have provider-observed usage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRequestObservation {
    pub request_fingerprint: String,
    pub usage: Option<UsageAmounts>,
    pub request_spend: Option<Arc<peer_protocol::RequestSpend>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelFailurePhase {
    Connect,
    Headers,
    FirstByte,
    MidStream,
    NoProgress,
    Publish,
    Terminal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportKind {
    Timeout,
    Connect,
    Eof,
    Reset,
    Tls,
    Http2,
    Body,
    Other,
}

impl TransportKind {
    fn classify(error: &reqwest::Error) -> Self {
        if error.is_timeout() {
            return Self::Timeout;
        }
        if request_error_matches(error, |e| e.is::<rustls::Error>()) {
            return Self::Tls;
        }
        if request_error_matches(error, |e| {
            e.downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::ConnectionReset)
        }) {
            return Self::Reset;
        }
        if request_error_matches(error, |e| {
            e.downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::UnexpectedEof)
                || e.downcast_ref::<hyper::Error>()
                    .is_some_and(hyper::Error::is_incomplete_message)
        }) {
            return Self::Eof;
        }
        if request_error_matches(error, |e| {
            e.downcast_ref::<hyper::Error>()
                .is_some_and(hyper::Error::is_parse_version_h2)
        }) {
            return Self::Http2;
        }
        if error.is_connect() {
            Self::Connect
        } else if error.is_body() || error.is_decode() {
            Self::Body
        } else {
            Self::Other
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::Connect => "connect",
            Self::Eof => "eof",
            Self::Reset => "reset",
            Self::Tls => "tls",
            Self::Http2 => "http2",
            Self::Body => "body",
            Self::Other => "other",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelError {
    pub code: &'static str,
    pub observation: Option<Box<ModelRequestObservation>>,
    pub context_overflow_status: Option<u16>,
    input_rejected: bool,
    pub http_status: Option<u16>,
    pub sse_event_kind: Option<&'static str>,
    pub provider_code: Option<&'static str>,
    pub transport_kind: Option<TransportKind>,
    pub failure_phase: Option<ModelFailurePhase>,
    pub retry_after_ms: Option<u64>,
    pub attempts_used: u32,
    /// Generated from recognized provider assertions. Never contains body text.
    pub http_detail: Option<&'static str>,
    /// Allowlisted `error.param` path. Boxed so `ModelError` stays within the
    /// result-size budget. Never contains message text or credentials.
    pub provider_param: Option<Box<str>>,
}

const TRANSIENT_CODES: &[&str] = &[
    "server_error",
    "internal_error",
    "internal",
    "api_error",
    "overloaded_error",
    "overloaded",
    "service_unavailable",
    "unavailable",
    "timeout",
    "upstream_timeout",
    "deadline_exceeded",
    "bad_gateway",
    "stream_interrupted",
    "connection_reset",
    "connection_error",
    "rate_limit",
    "rate_limit_error",
    "rate_limit_exceeded",
    "too_many_requests",
];
const QUOTA_CODES: &[&str] = &[
    "insufficient_quota",
    "quota_exceeded",
    "billing_hard_limit_reached",
    "billing_not_active",
    "billing_error",
    "usage_limit_reached",
    "monthly_limit_exceeded",
    "credits_exhausted",
];
const TERMINAL_CODES: &[&str] = &[
    "invalid_api_key",
    "invalid_request_error",
    "invalid_argument",
    "authentication_error",
    "permission_error",
    "permission_denied",
    "unauthenticated",
    "not_found",
    "resource_exhausted",
    "policy_violation",
    "content_policy_violation",
    "content_filter",
    "safety",
    "recitation",
    "prohibited_content",
    "blocklist",
    "spii",
    "refusal",
    "max_output_tokens",
    "max_tokens",
    "length",
    "model_length",
    "malformed_function_call",
    "unexpected_tool_call",
    "other",
    "context_length_exceeded",
    "prompt_too_long",
    "failed_precondition",
    "cancelled",
    "request_too_large",
    "string_above_max_length",
    "invalid_type",
    "missing_required_parameter",
    "unsupported_parameter",
    "unknown_parameter",
    "invalid_function_parameters",
    "model_not_found",
];

const CLIENT_REQUEST_CODES: &[&str] = &[
    "invalid_request_error",
    "invalid_argument",
    "not_found",
    "invalid_function_parameters",
    "unsupported_parameter",
    "unknown_parameter",
    "missing_required_parameter",
    "invalid_type",
    "string_above_max_length",
    "model_not_found",
];

impl ModelError {
    pub const AUTH_REJECTED: &'static str = "model_auth_rejected";

    pub const fn new(code: &'static str) -> Self {
        Self {
            code,
            observation: None,
            context_overflow_status: None,
            input_rejected: false,
            http_status: None,
            sse_event_kind: None,
            provider_code: None,
            transport_kind: None,
            failure_phase: None,
            retry_after_ms: None,
            attempts_used: 0,
            http_detail: None,
            provider_param: None,
        }
    }

    pub(super) fn at(mut self, phase: ModelFailurePhase) -> Self {
        self.failure_phase.get_or_insert(phase);
        self
    }

    pub(super) fn response(mut self, status: u16, retry_after_ms: Option<u64>) -> Self {
        self.http_status = Some(status);
        self.retry_after_ms = self.retry_after_ms.or(retry_after_ms);
        self
    }

    pub(super) fn request_failed(error: reqwest::Error) -> Self {
        let phase = if error.is_connect() {
            ModelFailurePhase::Connect
        } else {
            ModelFailurePhase::Headers
        };
        if request_error_matches(&error, |cause| {
            cause.to_string() == "tunnel error: proxy authorization required"
        }) {
            return Self::new("model_http_rejected")
                .response(407, None)
                .at(phase);
        }
        let code = if is_certificate_error(&error) {
            "model_tls_certificate_invalid"
        } else if error.is_timeout() {
            "model_timeout"
        } else if error.is_builder() {
            "model_request_invalid"
        } else {
            "model_transport_failed"
        };
        let mut failure = Self::new(code).at(phase);
        if !error.is_builder() {
            failure.transport_kind = Some(TransportKind::classify(&error));
        }
        failure
    }

    pub(super) fn provider_event(kind: &'static str, value: &Value) -> Self {
        let mut error = Self::new("model_provider_error");
        error.sse_event_kind = Some(kind);
        error.provider_code = if kind == "response.incomplete" {
            value
                .pointer("/response/incomplete_details/reason")
                .and_then(Value::as_str)
                .and_then(safe_code)
        } else {
            provider_code(error_object(value))
        };
        if matches!(
            error.provider_code,
            Some("context_length_exceeded" | "prompt_too_long")
        ) {
            error.code = "model_context_overflow";
            // Capacity recovery expects the equivalent rejection status.
            error.context_overflow_status = Some(400);
        }
        error.at(ModelFailurePhase::Terminal)
    }

    pub(super) fn terminal_stop(kind: &'static str, reason: Option<&str>) -> Self {
        let mut error = Self::new("model_stream_incomplete");
        error.sse_event_kind = Some(kind);
        error.provider_code = reason.and_then(safe_code);
        error.at(ModelFailurePhase::Terminal)
    }

    pub(super) fn http_access_rejection(status: u16) -> Option<Self> {
        matches!(status, 401 | 403).then(|| {
            Self::new(Self::AUTH_REJECTED)
                .response(status, None)
                .at(ModelFailurePhase::Headers)
        })
    }

    pub(super) fn gemini_429(body: &[u8]) -> Self {
        let parsed = serde_json::from_slice::<Value>(body).unwrap_or(Value::Null);
        let (code, delay) = super::gemini_error::classify(error_object(&parsed));
        Self::new(code)
            .response(429, delay)
            .at(ModelFailurePhase::Terminal)
    }

    pub(super) fn http(status: u16, body: &[u8]) -> Self {
        let parsed = serde_json::from_slice::<Value>(body).ok();
        let error = parsed.as_ref().map(error_object);
        let provider_code = error.and_then(provider_code);
        // Keep the pre-existing capacity recovery for textual HTTP assertions.
        // The response bytes never leave this function.
        let text = std::str::from_utf8(body).unwrap_or("").to_ascii_lowercase();
        let overflow = status == 413
            || matches!(status, 400 | 422)
                && [
                    "prompt_too_long",
                    "context_length_exceeded",
                    "maximum context length",
                    "maximum prompt length",
                    "context window",
                    "context too long",
                    "input is too long",
                    "exceeds model context",
                    "too many tokens",
                    "token limit",
                ]
                .iter()
                .any(|marker| text.contains(marker));
        let mut result = Self::new(if overflow {
            "model_context_overflow"
        } else {
            "model_http_rejected"
        });
        result.context_overflow_status = overflow.then_some(status);
        // Generic overflow detection above is intentionally broader. Only a
        // single, structured validation error without an execution envelope
        // can be used to authorize another model request during handoff.
        result.input_rejected = matches!(status, 400 | 422)
            && parsed
                .as_ref()
                .and_then(Value::as_object)
                .is_some_and(|root| {
                    root.keys()
                        .all(|k| matches!(k.as_str(), "error" | "request_id" | "type"))
                        && root.get("type").is_none_or(|v| v == "error")
                        && root
                            .get("error")
                            .and_then(Value::as_object)
                            .is_some_and(|e| {
                                e.keys().all(|k| {
                                    matches!(k.as_str(), "code" | "message" | "type" | "param")
                                }) && e.values().all(|v| v.is_string() || v.is_null())
                                    && matches!(
                                        e.get("code")
                                            .and_then(Value::as_str)
                                            .or_else(|| e.get("type").and_then(Value::as_str)),
                                        Some("context_length_exceeded" | "prompt_too_long")
                                    )
                            })
                });
        result.provider_code = provider_code;
        if status == 400 && provider_code == Some("invalid_argument") {
            let assertion = error.and_then(|e| e["message"].as_str());
            result.http_detail = match assertion {
                Some("bad schema") => Some("INVALID_ARGUMENT: bad schema"),
                Some(message)
                    if message.starts_with(
                        "Invalid JSON payload received. Unknown name \"additionalProperties\"",
                    ) =>
                {
                    Some(
                        "INVALID_ARGUMENT: Invalid JSON payload. Unsupported schema field additionalProperties.",
                    )
                }
                _ => None,
            };
        }
        if result.http_detail.is_none() {
            result.http_detail = error
                .and_then(|item| item["message"].as_str())
                .and_then(static_request_detail);
        }
        result.provider_param = error
            .and_then(|item| item["param"].as_str())
            .and_then(safe_param)
            .map(String::into_boxed_str);
        result
            .response(status, None)
            .at(ModelFailurePhase::Terminal)
    }

    /// Only a structured, pre-stream input validation rejection is proof
    /// that generation did not start. Proxy 413, matching message text and
    /// SSE errors can all carry ambiguous execution or billing.
    pub fn rejected_handoff_before_execution(&self) -> bool {
        self.input_rejected
            && self.code == "model_context_overflow"
            && matches!(self.http_status, Some(400 | 422))
            && self.context_overflow_status == self.http_status
            && matches!(
                self.provider_code,
                Some("context_length_exceeded" | "prompt_too_long")
            )
            && self.transport_kind.is_none()
            && self.sse_event_kind.is_none()
            && self.observed_usage().is_none()
            && self.attempts_used <= 1
    }

    /// Deterministic client rejection. Retrying the same body cannot succeed.
    pub fn is_deterministic_client_rejection(&self) -> bool {
        if self.is_usage_limit()
            || matches!(
                self.code,
                "model_timeout"
                    | "model_transport_failed"
                    | "model_stream_interrupted"
                    | "model_stream_incomplete"
                    | "empty_model_response"
                    | "model_empty_response"
            )
            || matches!(
                self.http_status,
                Some(401 | 403 | 408 | 429) | Some(500..=599)
            )
        {
            return false;
        }
        if matches!(self.http_status, Some(400 | 404 | 422)) {
            return true;
        }
        self.provider_code
            .is_some_and(|code| CLIENT_REQUEST_CODES.contains(&code))
    }

    /// Channel-level faults still trip the provider circuit. A bad request does not.
    pub fn counts_toward_provider_circuit(&self) -> bool {
        !self.is_deterministic_client_rejection()
    }

    /// Stop the current foreground tick instead of issuing the next request.
    pub fn halts_foreground_tick(&self) -> bool {
        self.code == Self::AUTH_REJECTED
            || self.is_usage_limit()
            || self.is_deterministic_client_rejection()
    }

    pub(super) fn observed(
        mut self,
        fingerprint: String,
        usage: Option<UsageAmounts>,
        request_spend: Option<Arc<peer_protocol::RequestSpend>>,
    ) -> Self {
        self.observation = Some(Box::new(ModelRequestObservation {
            request_fingerprint: fingerprint,
            usage,
            request_spend,
        }));
        self
    }

    /// A 429 alone establishes a rejection, not exhaustion of a billing pool.
    pub fn limit_kind(&self) -> Option<&'static str> {
        if self.code == super::gemini_error::SPEND
            || self.provider_code.is_some_and(|v| QUOTA_CODES.contains(&v))
        {
            Some("quota_exhausted")
        } else if self.code == super::gemini_error::UNKNOWN {
            Some("usage_limit_unknown")
        } else if self.is_usage_limit() {
            Some("rate_limited")
        } else {
            None
        }
    }

    pub fn is_usage_limit(&self) -> bool {
        self.http_status == Some(429)
            || self.code.contains("rate_limit")
            || self.provider_code.is_some_and(|code| {
                QUOTA_CODES.contains(&code)
                    || matches!(
                        code,
                        "rate_limit"
                            | "rate_limit_error"
                            | "rate_limit_exceeded"
                            | "too_many_requests"
                            | "overloaded"
                            | "overloaded_error"
                            | "resource_exhausted"
                    )
            })
    }

    pub fn is_transient_retryable(&self) -> bool {
        if matches!(
            self.code,
            "CANCELLED" | Self::AUTH_REJECTED | "model_tls_certificate_invalid"
        ) || self.context_overflow_status.is_some()
            || self.provider_code.is_some_and(|code| {
                QUOTA_CODES.contains(&code)
                    || (TERMINAL_CODES.contains(&code) && !TRANSIENT_CODES.contains(&code))
            })
        {
            return false;
        }
        if self.sse_event_kind.is_some() {
            return self.code == "model_provider_error"
                && self.provider_code.is_some_and(|code| {
                    TRANSIENT_CODES.contains(&code)
                        && (self.sse_event_kind != Some("response.incomplete")
                            || !matches!(
                                code,
                                "rate_limit"
                                    | "rate_limit_error"
                                    | "rate_limit_exceeded"
                                    | "too_many_requests"
                            ))
                });
        }
        if let Some(status) = self.http_status.filter(|status| *status >= 300) {
            return match status {
                429 => matches!(self.code, "model_http_rejected" | super::gemini_error::RATE),
                408 | 500 | 502 | 503 | 504 | 520..=524 => true,
                _ => false,
            };
        }
        matches!(
            self.code,
            "model_timeout"
                | "model_transport_failed"
                | "model_stream_interrupted"
                | "model_stream_incomplete"
        )
    }

    pub fn observed_usage(&self) -> Option<&UsageAmounts> {
        self.observation.as_deref().and_then(|o| o.usage.as_ref())
    }

    pub fn format_http_rejection(&self) -> Option<String> {
        let status = self.http_status?;
        if self.code != "model_http_rejected" {
            return None;
        }
        Some(match self.http_detail {
            Some(detail) => format!("HTTP {status} ({}): {detail}", self.code),
            None => format!("HTTP {status} ({})", self.code),
        })
    }

    /// Stable error category and bounded metadata. Safe to forward or log.
    pub fn format_diagnostic(&self) -> Option<String> {
        let mut fields = Vec::new();
        if let Some(phase) = self.failure_phase {
            fields.push(format!("failure_phase={phase:?}"));
        }
        if let Some(kind) = self.transport_kind {
            fields.push(format!("transport_kind={}", kind.label()));
        }
        if let Some(status) = self.http_status {
            fields.push(format!("http_status={status}"));
        }
        if let Some(kind) = self.sse_event_kind {
            fields.push(format!("sse_event_kind={kind}"));
        }
        if let Some(code) = self.provider_code {
            fields.push(format!("provider_code={code}"));
        }
        if let Some(delay) = self.retry_after_ms {
            fields.push(format!("retry_after_ms={delay}"));
        }
        if self.attempts_used != 0 {
            fields.push(format!("attempts_used={}", self.attempts_used));
        }
        if let Some(param) = self.provider_param.as_deref().filter(|s| !s.is_empty()) {
            fields.push(format!("param={param}"));
        }
        if let Some(detail) = self.http_detail.filter(|s| !s.is_empty()) {
            fields.push(format!("detail={detail}"));
        }
        (!fields.is_empty()).then(|| {
            let label = self
                .format_http_rejection()
                .unwrap_or_else(|| self.code.into());
            format!("{label} [{}]", fields.join(", "))
        })
    }
}

impl std::fmt::Display for ModelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code)
    }
}
impl std::error::Error for ModelError {}

fn error_object(root: &Value) -> &Value {
    let root = root
        .as_array()
        .and_then(|items| items.first())
        .unwrap_or(root);
    root.get("error")
        .filter(|v| !v.is_null())
        .or_else(|| root.pointer("/response/error").filter(|v| !v.is_null()))
        .or_else(|| root.get("promptFeedback").filter(|v| !v.is_null()))
        .unwrap_or(root)
}

fn provider_code(error: &Value) -> Option<&'static str> {
    let codes = ["code", "reason", "blockReason", "status", "type"]
        .into_iter()
        .filter_map(|key| error[key].as_str().and_then(safe_code));
    // A deterministic code wins even when a second field reports a broad
    // upstream category (e.g. insufficient_quota + rate_limit_error).
    codes
        .clone()
        .find(|code| !TRANSIENT_CODES.contains(code))
        .or_else(|| codes.into_iter().next())
}

fn safe_param(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if !(1..=64).contains(&raw.len()) || raw.to_ascii_lowercase().contains("bearer") {
        return None;
    }
    let mut chars = raw.chars();
    let first = chars.next()?;
    if !(first.is_ascii_alphabetic() || first == '_') {
        return None;
    }
    raw.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '[' | ']' | '-'))
        .then(|| raw.to_owned())
}

fn static_request_detail(message: &str) -> Option<&'static str> {
    const RULES: &[(&str, &str)] = &[
        (
            "Function tools with reasoning_effort are not supported",
            "chat_tools_reasoning_unsupported",
        ),
        (
            "not supported in /v1/chat/completions",
            "chat_endpoint_unsupported",
        ),
        ("Invalid schema for function", "invalid_function_parameters"),
        ("Unsupported parameter", "unsupported_parameter"),
        ("Unknown parameter", "unknown_parameter"),
    ];
    RULES
        .iter()
        .find(|(prefix, _)| message.contains(prefix))
        .map(|(_, detail)| *detail)
}

fn safe_code(raw: &str) -> Option<&'static str> {
    (raw.len() <= 64)
        .then(|| {
            TRANSIENT_CODES
                .iter()
                .chain(QUOTA_CODES)
                .chain(TERMINAL_CODES)
                .copied()
                .find(|code| code.eq_ignore_ascii_case(raw))
        })
        .flatten()
}

fn is_certificate_error(error: &(dyn std::error::Error + 'static)) -> bool {
    request_error_matches(error, |cause| {
        matches!(
            cause.downcast_ref::<rustls::Error>(),
            Some(
                rustls::Error::InvalidCertificate(_)
                    | rustls::Error::NoCertificatesPresented
                    | rustls::Error::UnsupportedNameType
            )
        )
    })
}

fn request_error_matches(
    error: &(dyn std::error::Error + 'static),
    predicate: impl Fn(&(dyn std::error::Error + 'static)) -> bool,
) -> bool {
    let mut cause = Some(error);
    while let Some(error) = cause {
        if predicate(error) {
            return true;
        }
        // io::Error may omit its embedded error from source() itself.
        cause = error
            .downcast_ref::<std::io::Error>()
            .and_then(std::io::Error::get_ref)
            .map(|error| error as &(dyn std::error::Error + 'static))
            .or_else(|| error.source());
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn transport_kind_is_allowlisted_and_discards_request_data() {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "http://{}/private?key=secret",
            listener.local_addr().unwrap()
        );
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = [0; 2048];
            let _ = stream.read(&mut buf).await.unwrap();
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        for expected in [TransportKind::Eof, TransportKind::Connect] {
            let err = client
                .get(&url)
                .bearer_auth("secret")
                .header("x-private", "token")
                .send()
                .await
                .unwrap_err();
            let failure = ModelError::request_failed(err);
            assert_eq!(failure.code, "model_transport_failed");
            assert_eq!(failure.transport_kind, Some(expected));
            let detail = failure.format_diagnostic().unwrap();
            assert!(detail.contains(&format!("transport_kind={}", expected.label())));
            for forbidden in [
                "http",
                "127.0.0.1",
                "private",
                "secret",
                "token",
                "Bearer",
                "Authorization",
            ] {
                assert!(!detail.contains(forbidden));
            }
        }
        server.await.unwrap();
    }

    #[test]
    fn model_error_stays_small_enough_for_result_returns() {
        assert!(
            std::mem::size_of::<ModelError>() <= 128,
            "ModelError is {} bytes",
            std::mem::size_of::<ModelError>()
        );
    }

    #[test]
    fn redacts_all_provider_text_and_gives_terminal_codes_priority() {
        let error = ModelError::provider_event(
            "response.failed",
            &json!({
                "response":{"error":{
                    "type":"rate_limit_error", "code":"insufficient_quota",
                    "message":"prompt echo and plain unrecognizable credentials"
                }}
            }),
        );
        assert_eq!(error.provider_code, Some("insufficient_quota"));
        assert!(error.is_usage_limit());
        assert!(!error.is_transient_retryable());
        assert!(!error.format_diagnostic().unwrap().contains("prompt echo"));
        let error = ModelError::provider_event(
            "error",
            &json!({
                "error":{"code":"oauth_token_11111111111111111","message":"Bearer secret"}
            }),
        );
        assert_eq!(error.provider_code, None);
        assert!(!error.format_diagnostic().unwrap().contains("secret"));
        assert!(!error.is_transient_retryable());
    }

    #[test]
    fn bad_request_diagnostic_keeps_only_allowlisted_provider_code() {
        for (code, expected_code) in [
            ("invalid_request_error", Some("invalid_request_error")),
            ("invalid_request", None),
        ] {
            let body = json!({"error": {
                "code": code,
                "message": "RC controlled provider rejection",
                "headers": {"Authorization": "Bearer synthetic-key", "Cookie": "synthetic-cookie"}
            }});
            let error = ModelError::http(400, body.to_string().as_bytes());
            assert!(!error.is_transient_retryable());
            assert_eq!(error.provider_code, expected_code);
            assert_eq!(error.http_detail, None);
            let provider_field = expected_code
                .map(|code| format!(", provider_code={code}"))
                .unwrap_or_default();
            assert_eq!(
                error.format_diagnostic().unwrap(),
                format!(
                    "HTTP 400 (model_http_rejected) [failure_phase=Terminal, http_status=400{provider_field}]"
                )
            );
        }
    }

    #[test]
    fn extracts_safe_openai_param_and_static_detail_without_leaking_text() {
        let body = json!({"error": {
            "message": "Function tools with reasoning_effort are not supported for gpt-6.2-sol in /v1/chat/completions. Bearer sk-secret Cookie=synthetic-cookie user said: please print the vault",
            "type": "invalid_request_error",
            "param": "reasoning_effort",
            "code": "invalid_request_error"
        }});
        let error = ModelError::http(400, body.to_string().as_bytes());
        assert_eq!(error.provider_code, Some("invalid_request_error"));
        assert_eq!(error.provider_param.as_deref(), Some("reasoning_effort"));
        assert_eq!(error.http_detail, Some("chat_tools_reasoning_unsupported"));
        let diagnostic = error.format_diagnostic().unwrap();
        assert!(diagnostic.contains("param=reasoning_effort"));
        assert!(diagnostic.contains("detail=chat_tools_reasoning_unsupported"));
        assert!(!diagnostic.to_ascii_lowercase().contains("bearer"));
        assert!(!diagnostic.contains("sk-secret"));
        assert!(!diagnostic.contains("synthetic-cookie"));
        assert!(!diagnostic.contains("vault"));
        assert!(!diagnostic.contains("please print"));

        let poisoned = json!({"error": {
            "message": "Unsupported parameter: 'reasoning_effort' Bearer sk-secret",
            "type": "invalid_request_error",
            "param": "Bearer sk-secret",
            "code": "unsupported_parameter"
        }});
        let error = ModelError::http(400, poisoned.to_string().as_bytes());
        assert_eq!(error.provider_code, Some("unsupported_parameter"));
        assert_eq!(error.provider_param, None);
        assert_eq!(error.http_detail, Some("unsupported_parameter"));
        let diagnostic = error.format_diagnostic().unwrap();
        assert!(!diagnostic.contains("sk-secret"));
        assert!(!diagnostic.to_ascii_lowercase().contains("bearer"));
        assert!(error.is_deterministic_client_rejection());
        assert!(!error.counts_toward_provider_circuit());
        assert!(error.halts_foreground_tick());

        let quota = ModelError::http(400, br#"{"error":{"type":"invalid_request_error","code":"insufficient_quota","param":"model"}}"#);
        assert!(quota.is_usage_limit());
        assert!(!quota.is_deterministic_client_rejection());
        assert!(quota.counts_toward_provider_circuit());

        let unavailable = ModelError::http(
            503,
            br#"{"error":{"type":"server_error","message":"busy"}}"#,
        );
        assert!(!unavailable.is_deterministic_client_rejection());
        assert!(unavailable.counts_toward_provider_circuit());
        assert!(!unavailable.halts_foreground_tick());
    }

    #[test]
    fn generates_safe_http_detail_for_known_schema_assertion() {
        let error = ModelError::http(400, br#"[{"error":{"status":"INVALID_ARGUMENT","message":"Invalid JSON payload received. Unknown name \"additionalProperties\". secret tail"}}]"#);
        let label = error.format_http_rejection().unwrap();
        assert!(label.starts_with("HTTP 400 (model_http_rejected): INVALID_ARGUMENT:"));
        assert!(label.contains("additionalProperties"));
        assert!(!label.contains("secret tail"));
    }
}

#[cfg(test)]
#[test]
fn handoff_rejection_needs_pre_execution_proof() {
    let body = br#"{"error":{"code":"context_length_exceeded"}}"#;
    assert!(ModelError::http(400, body).rejected_handoff_before_execution());
    assert!(!ModelError::http(413, body).rejected_handoff_before_execution());
    assert!(!ModelError::http(400, b"maximum context length").rejected_handoff_before_execution());
    assert!(!ModelError::http(500, body).rejected_handoff_before_execution());
    for response in [
        r#"{"error":{"code":"context_length_exceeded"},"usage":{"output_tokens":1}}"#,
        r#"{"response":{"error":{"code":"prompt_too_long"}}}"#,
        r#"{"error":{"code":"context_length_exceeded","output":"partial"}}"#,
        r#"{"code":"context_length_exceeded"}"#,
        r#"{"error":{"code":"context_length_exceeded"},"started":true}"#,
    ] {
        assert!(!ModelError::http(400, response.as_bytes()).rejected_handoff_before_execution());
    }
    let mut stream = ModelError::http(400, body);
    stream.sse_event_kind = Some("error");
    assert!(!stream.rejected_handoff_before_execution());
}

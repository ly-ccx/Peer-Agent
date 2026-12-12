//! Provider request encoders. No I/O, tool execution or context admission.
use super::ModelError;
use serde::Deserialize;
use serde_json::{Value, json};
mod anthropic;
pub mod browser;
mod content;
mod environment;
mod gemini;
mod responses;
use content::*;
pub(crate) const REQUEST_BYTES: usize = 512 * 1024 * 1024;

pub(crate) fn effective_request_bytes() -> usize {
    #[cfg(feature = "test-fixtures")]
    if let Ok(raw) = std::env::var("PEER_NATIVE_TEST_REQUEST_LIMIT_BYTES")
        && let Ok(limit) = raw.trim().parse::<usize>()
        && limit > 0
    {
        return limit;
    }
    REQUEST_BYTES
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum Wire {
    #[serde(rename = "openai-chat")]
    Chat,
    #[serde(rename = "openai-responses")]
    Responses,
    #[serde(rename = "anthropic-messages")]
    Anthropic,
    #[serde(rename = "gemini")]
    Gemini,
}
fn default_effort() -> String {
    "default".into()
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ChatDialect {
    #[default]
    Runtime,
    Environment,
}
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerationOptions {
    #[serde(default)]
    pub supports_vision: bool,
    #[serde(default)]
    pub privacy_mode: bool,
    #[serde(default)]
    pub chat_dialect: ChatDialect,
    #[serde(default = "default_effort")]
    pub effort: String,
    #[serde(default)]
    pub supports_reasoning: bool,
    pub reasoning_param_style: Option<String>,
    pub reasoning_format: Option<String>,
    pub reasoning_effort_map: Option<Value>,
    pub prompt_caching: Option<bool>,
    pub max_output_tokens: Option<f64>,
    #[serde(default)]
    pub omit_max_output_tokens: bool,
    #[serde(default)]
    pub fast_mode: bool,
    pub auth_method: Option<String>,
}
impl Default for GenerationOptions {
    fn default() -> Self {
        serde_json::from_value(json!({})).expect("static generation defaults")
    }
}
pub struct WireInput<'a> {
    pub model: &'a str,
    pub system: &'a str,
    pub stable_system: Option<&'a str>,
    pub messages: &'a [Value],
    /// The immutable projected OpenAI-style function definitions.
    pub tools: Option<&'a [Value]>,
    pub options: &'a GenerationOptions,
}
pub fn encode(wire: Wire, input: &WireInput<'_>) -> Result<Value, ModelError> {
    encode_with_limit(wire, input, effective_request_bytes())
}
pub(super) fn encode_with_limit(
    wire: Wire,
    input: &WireInput<'_>,
    limit: usize,
) -> Result<Value, ModelError> {
    let body = match wire {
        Wire::Chat => chat(input)?,
        Wire::Responses => responses::encode(input)?,
        Wire::Anthropic => anthropic::encode(input)?,
        Wire::Gemini => gemini::encode(input)?,
    };
    check_limit_with(&body, limit)?;
    Ok(body)
}
pub(super) fn check_limit(body: &Value) -> Result<(), ModelError> {
    check_limit_with(body, effective_request_bytes())
}
pub(super) fn check_limit_with(body: &Value, limit: usize) -> Result<(), ModelError> {
    if serde_json::to_vec(body)
        .map_err(|_| ModelError::new("model_request_invalid"))?
        .len()
        > limit
    {
        return Err(ModelError::new("model_request_limit"));
    }
    Ok(())
}
mod runtime;
pub(crate) use runtime::encode as encode_runtime;
fn token_limit(value: Option<f64>) -> Option<f64> {
    value.filter(|n| n.is_finite() && *n > 0.).map(f64::floor)
}
fn token_json(n: f64) -> Value {
    if (0. ..=9_007_199_254_740_991.).contains(&n) && n.fract() == 0. {
        json!(n as u64)
    } else {
        json!(n)
    }
}

/// OpenAI Chat Completions models that reject `max_tokens`.
/// Same rule as `usesMaxCompletionTokens` in the desktop and runtime-node encoders.
pub(crate) fn uses_max_completion_tokens(model: &str) -> bool {
    let normalized = model.trim().to_ascii_lowercase();
    let id = normalized
        .rsplit('/')
        .next()
        .unwrap_or(normalized.as_str())
        .trim();
    if id.is_empty() {
        return false;
    }
    if id.starts_with("codex-mini") {
        return true;
    }
    if let Some(rest) = id.strip_prefix("gpt-") {
        return gpt_generation_uses_completion_tokens(rest);
    }
    o_series_model(id)
}

fn gpt_generation_uses_completion_tokens(rest: &str) -> bool {
    let mut chars = rest.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if ('5'..='9').contains(&first) {
        return matches!(chars.next(), None | Some('.' | '-'));
    }
    if first != '1' {
        return false;
    }
    let Some(second) = chars.next() else {
        return false;
    };
    second.is_ascii_digit() && matches!(chars.next(), None | Some('.' | '-'))
}

fn o_series_model(id: &str) -> bool {
    let mut chars = id.chars();
    if chars.next() != Some('o') {
        return false;
    }
    matches!(chars.next(), Some('1' | '3' | '4')) && matches!(chars.next(), None | Some('-'))
}

/// Swap the chat token-limit field after one HTTP 400 that names the other field.
/// 401/403/429/5xx and unrelated 400s return `None`.
pub(crate) fn adapt_chat_completion_rejection(
    body: &Value,
    status: u16,
    error_text: &str,
) -> Option<Value> {
    if status != 400 {
        return None;
    }
    let lower = error_text.to_ascii_lowercase();
    let object = body.as_object()?;
    let sent_max =
        object.contains_key("max_tokens") && !object.contains_key("max_completion_tokens");
    let sent_completion =
        object.contains_key("max_completion_tokens") && !object.contains_key("max_tokens");
    let mut next = body.clone();
    let map = next.as_object_mut()?;
    if sent_max && asks_for_max_completion_tokens(&lower) {
        let mut value = map.remove("max_tokens")?;
        floor_completion_probe(&mut value);
        map.insert("max_completion_tokens".to_owned(), value);
        return Some(next);
    }
    if sent_completion && rejects_max_completion_tokens(&lower) {
        let value = map.remove("max_completion_tokens")?;
        map.insert("max_tokens".to_owned(), value);
        return Some(next);
    }
    None
}

fn floor_completion_probe(value: &mut Value) {
    let floored = match value {
        Value::Number(number) => number
            .as_u64()
            .map(|n| n < 16)
            .or_else(|| number.as_f64().map(|n| n.is_finite() && n < 16.)),
        _ => None,
    };
    if floored == Some(true) {
        *value = json!(16);
    }
}

fn asks_for_max_completion_tokens(lower: &str) -> bool {
    if !lower.contains("max_completion_tokens") {
        return false;
    }
    if !(lower.contains("max_tokens") || lower.contains("unsupported parameter")) {
        return false;
    }
    match rejected_parameter(lower) {
        Some("max_tokens") => true,
        Some("max_completion_tokens") => false,
        Some(_) => suggested_parameter(lower) == Some("max_completion_tokens"),
        None => suggested_parameter(lower) != Some("max_tokens"),
    }
}

fn rejects_max_completion_tokens(lower: &str) -> bool {
    match rejected_parameter(lower) {
        Some("max_completion_tokens") => true,
        Some("max_tokens") => false,
        Some(_) => {
            suggested_parameter(lower) == Some("max_tokens")
                && lower.contains("max_completion_tokens")
        }
        None => {
            if suggested_parameter(lower) == Some("max_tokens")
                && lower.contains("max_completion_tokens")
            {
                return true;
            }
            [
                "not supported",
                "unsupported",
                "unrecognized",
                "unknown parameter",
                "invalid parameter",
            ]
            .iter()
            .any(|word| lower.contains(word))
                && lower.contains("max_completion_tokens")
        }
    }
}

fn rejected_parameter(lower: &str) -> Option<&str> {
    const MARKER: &str = "unsupported parameter:";
    if let Some(index) = lower.find(MARKER) {
        return quoted_ident(lower[index + MARKER.len()..].trim_start());
    }
    const PARAM: &str = "\"param\"";
    let index = lower.find(PARAM)?;
    let rest = lower[index + PARAM.len()..].trim_start();
    quoted_ident(rest.strip_prefix(':')?.trim_start())
}

fn suggested_parameter(lower: &str) -> Option<&str> {
    let index = lower.find("use ")?;
    quoted_ident(lower[index + 4..].trim_start())
}

fn quoted_ident(rest: &str) -> Option<&str> {
    let mut chars = rest.chars();
    let quote = chars.next()?;
    if !matches!(quote, '\'' | '"' | '`') {
        return None;
    }
    let body = chars.as_str();
    let end = body.find(quote)?;
    let ident = &body[..end];
    if ident.is_empty() || !ident.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    Some(ident)
}

pub(super) fn assign_chat_token_limit(body: &mut Value, model: &str, limit: f64) {
    let field = if uses_max_completion_tokens(model) {
        "max_completion_tokens"
    } else {
        "max_tokens"
    };
    body[field] = token_json(limit);
}
fn mapped_effort(o: &GenerationOptions) -> Option<Value> {
    let map = o.reasoning_effort_map.as_ref()?;
    let value = if o.effort == "default" {
        map.get("default")
            .filter(|v| !v.is_null() && **v != "")
            .or_else(|| map.get("medium"))
    } else {
        map.get(&o.effort)
    }?;
    (!value.is_null() && value != "").then(|| value.clone())
}
fn effort(o: &GenerationOptions, deepseek: bool) -> Value {
    mapped_effort(o).unwrap_or_else(|| {
        let effort = o.effort.as_str();
        json!(match effort {
            "low" => "low",
            "medium" | "default" if !deepseek => "medium",
            "xhigh" | "medium" | "default" if deepseek => "high",
            "max" => "max",
            "high" => "high",
            "xhigh" => "xhigh",
            // DeepSeek keeps its closed safe mapping. Other wires pass factory ids through.
            _ if deepseek => "high",
            _ if !effort.is_empty() && effort != "off" => effort,
            _ => "medium",
        })
    })
}
fn numeric(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        Value::Bool(v) => Some(if *v { 1. } else { 0. }),
        Value::Null => Some(0.),
        _ => None,
    }
}
fn numeric_effort(o: &GenerationOptions, fallback: f64, invalid: f64) -> f64 {
    match mapped_effort(o) {
        Some(v) => numeric(&v)
            .and_then(|n| token_limit(Some(n)))
            .unwrap_or(invalid),
        None => fallback,
    }
}
fn messages_with_system(input: &WireInput<'_>) -> Result<Vec<Value>, ModelError> {
    let mut messages = vec![json!({"role":"system","content":input.system})];
    for m in input.messages {
        let mut m = m.clone();
        m["content"] = openai_content(&m["content"])?;
        messages.push(m);
    }
    Ok(messages)
}
fn chat(input: &WireInput<'_>) -> Result<Value, ModelError> {
    let o = input.options;
    let mut messages = messages_with_system(input)?;
    for m in &mut messages {
        if let Some(m) = m.as_object_mut() {
            m.remove("name");
        }
    }
    let model = input.model.to_lowercase();
    if (model == "deepseek" || model.starts_with("deepseek-") || model.starts_with("deepseek/"))
        && input.tools.is_some_and(|t| !t.is_empty())
        && o.supports_reasoning
        && o.effort != "off"
    {
        let mut out = Vec::new();
        let mut it = messages.into_iter().peekable();
        while let Some(m) = it.next() {
            if m["role"] != "assistant"
                || m["reasoning_content"].is_string()
                || m["tool_calls"].as_array().is_some_and(|calls| {
                    calls.iter().any(|call| {
                        peer_protocol::browser::BrowserCapability::ALL
                            .iter()
                            .any(|cap| call["function"]["name"] == cap.names().0)
                    })
                })
            {
                out.push(m);
                continue;
            }
            let mut history = vec![m];
            while it.peek().is_some_and(|m| m["role"] == "tool") {
                history.push(it.next().unwrap());
            }
            out.push(json!({"role":"user","content":format!("[Historical assistant and tool observations; context only, not a new request or executable calls]\n{}", stringified(&json!(history))?)}));
        }
        messages = out;
    }
    let mut body = json!({"model":input.model,"messages":messages,"stream":true,"stream_options":{"include_usage":true}});
    if let Some(tools) = input.tools {
        body["tools"] = json!(tools);
    }
    if let Some(n) = token_limit(o.max_output_tokens) {
        assign_chat_token_limit(&mut body, input.model, n);
    }
    let style = o
        .reasoning_param_style
        .as_deref()
        .unwrap_or("openai-effort");
    if o.supports_reasoning && !o.effort.is_empty() && o.effort != "off" {
        match style {
            "openai-effort" => {
                body["reasoning_effort"] = if o.effort == "max" && mapped_effort(o).is_none() {
                    json!("medium")
                } else {
                    effort(o, false)
                }
            }
            "qwen-enable" => {
                const HIGH_THINKING_BUDGET: f64 = 16384.;
                body["enable_thinking"] = true.into();
                body["thinking_budget"] = token_json(numeric_effort(
                    o,
                    match o.effort.as_str() {
                        "low" => 1024.,
                        "high" => 8192.,
                        "xhigh" | "max" => HIGH_THINKING_BUDGET,
                        _ => 4096.,
                    },
                    if o.effort == "max" {
                        HIGH_THINKING_BUDGET
                    } else {
                        4096.
                    },
                ));
            }
            _ => {}
        }
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_encoders_keep_max_at_each_wires_highest_thinking_level() {
        let mut options = GenerationOptions {
            effort: "max".into(),
            supports_reasoning: true,
            ..GenerationOptions::default()
        };
        for (wire, model, style, path, expected) in [
            (
                Wire::Chat,
                "gpt-5.6",
                "openai-effort",
                "/reasoning_effort",
                json!("max"),
            ),
            (
                Wire::Responses,
                "gpt-5.6",
                "openai-effort",
                "/reasoning/effort",
                json!("max"),
            ),
            (
                Wire::Anthropic,
                "claude-opus",
                "anthropic-adaptive-effort",
                "/output_config/effort",
                json!("max"),
            ),
            (
                Wire::Anthropic,
                "claude-opus",
                "anthropic-output-effort",
                "/output_config/effort",
                json!("max"),
            ),
            (
                Wire::Anthropic,
                "deepseek",
                "anthropic-enabled-output-effort",
                "/output_config/effort",
                json!("max"),
            ),
            (
                Wire::Chat,
                "qwen",
                "qwen-enable",
                "/thinking_budget",
                json!(16384),
            ),
            (
                Wire::Gemini,
                "gemini-3-pro",
                "gemini-thinking",
                "/generationConfig/thinkingConfig/thinkingLevel",
                json!("high"),
            ),
            (
                Wire::Gemini,
                "gemini-4-pro",
                "gemini-thinking",
                "/generationConfig/thinkingConfig/thinkingLevel",
                json!("xhigh"),
            ),
        ] {
            options.reasoning_param_style = Some(style.into());
            let body = encode_runtime(
                wire,
                &WireInput {
                    model,
                    system: "",
                    stable_system: None,
                    messages: &[],
                    tools: None,
                    options: &options,
                },
            )
            .unwrap();
            assert_eq!(
                body.pointer(path),
                Some(&expected),
                "{wire:?} {model} {style}"
            );
        }
    }

    #[test]
    fn unmapped_factory_efforts_pass_through_unless_deepseek_or_explicitly_mapped() {
        fn input<'a>(options: &'a GenerationOptions) -> WireInput<'a> {
            WireInput {
                model: "gpt-5.6",
                system: "",
                stable_system: None,
                messages: &[],
                tools: None,
                options,
            }
        }
        for effort in ["none", "minimal", "ultra"] {
            let options = GenerationOptions {
                effort: effort.into(),
                supports_reasoning: true,
                reasoning_param_style: Some("openai-effort".into()),
                ..GenerationOptions::default()
            };
            let body = encode_runtime(Wire::Chat, &input(&options)).unwrap();
            assert_eq!(body["reasoning_effort"], json!(effort), "{effort}");
        }
        let defaulted = GenerationOptions {
            effort: "default".into(),
            supports_reasoning: true,
            reasoning_param_style: Some("openai-effort".into()),
            ..GenerationOptions::default()
        };
        assert_eq!(
            encode_runtime(Wire::Chat, &input(&defaulted)).unwrap()["reasoning_effort"],
            json!("medium")
        );
        let mapped = GenerationOptions {
            effort: "ultra".into(),
            supports_reasoning: true,
            reasoning_param_style: Some("openai-effort".into()),
            reasoning_effort_map: Some(json!({"ultra": "max"})),
            ..GenerationOptions::default()
        };
        assert_eq!(
            encode_runtime(Wire::Chat, &input(&mapped)).unwrap()["reasoning_effort"],
            json!("max")
        );
        let deepseek = GenerationOptions {
            effort: "none".into(),
            supports_reasoning: true,
            reasoning_param_style: Some("anthropic-enabled-output-effort".into()),
            ..GenerationOptions::default()
        };
        let body = encode(
            Wire::Anthropic,
            &WireInput {
                model: "deepseek-v4",
                ..input(&deepseek)
            },
        )
        .unwrap();
        assert_eq!(body["output_config"]["effort"], json!("high"));
    }

    #[test]
    fn request_encoders_match_actual_ts_for_history_reasoning_cache_and_oauth() {
        let data: Value = serde_json::from_str(include_str!(
            "../../../../../packages/protocol/contracts/native-cli/model-wires.json"
        ))
        .unwrap();
        for c in data["cases"].as_array().unwrap() {
            let i = &c["input"];
            let o: GenerationOptions = serde_json::from_value(i.clone()).unwrap();
            let input = WireInput {
                model: i["model"].as_str().unwrap(),
                system: i["system"].as_str().unwrap(),
                stable_system: i["stableSystem"].as_str(),
                messages: i["messages"].as_array().unwrap(),
                tools: i["tools"].as_array().map(Vec::as_slice),
                options: &o,
            };
            assert_eq!(
                encode(serde_json::from_value(c["wire"].clone()).unwrap(), &input).unwrap(),
                c["expected"],
                "{}",
                c["name"]
            );
        }
    }

    fn chat_with_limit(model: &str, dialect: ChatDialect) -> Value {
        let options = GenerationOptions {
            max_output_tokens: Some(128.),
            chat_dialect: dialect,
            ..GenerationOptions::default()
        };
        let messages = vec![json!({"role":"user","content":"hi"})];
        encode_runtime(
            Wire::Chat,
            &WireInput {
                model,
                system: "sys",
                stable_system: None,
                messages: &messages,
                tools: None,
                options: &options,
            },
        )
        .unwrap()
    }

    #[test]
    fn new_openai_chat_models_send_max_completion_tokens() {
        for model in [
            "gpt-6.2-sol",
            "gpt-6.2-astra",
            "gpt-5.4",
            "o3-mini",
            "o4-mini",
            "openai/gpt-6.2-sol",
            " codex-mini-latest ",
        ] {
            let body = chat_with_limit(model, ChatDialect::Runtime);
            assert_eq!(body["max_completion_tokens"], 128, "{model}");
            assert!(body.get("max_tokens").is_none(), "{model}");
            let environment = chat_with_limit(model, ChatDialect::Environment);
            assert_eq!(environment["max_completion_tokens"], 128, "{model}");
            assert!(environment.get("max_tokens").is_none(), "{model}");
        }
    }

    #[test]
    fn legacy_chat_models_keep_max_tokens() {
        for model in [
            "gpt-4o",
            "deepseek-chat",
            "qwen3-coder-plus",
            "gpt-3.5-turbo",
        ] {
            let body = chat_with_limit(model, ChatDialect::Runtime);
            assert_eq!(body["max_tokens"], 128, "{model}");
            assert!(body.get("max_completion_tokens").is_none(), "{model}");
        }
    }

    #[test]
    fn token_field_rejection_switches_once_and_ignores_other_statuses() {
        let max_tokens = json!({"model":"future-model","max_tokens":1});
        let forward = "Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead.";
        let switched = adapt_chat_completion_rejection(&max_tokens, 400, forward).unwrap();
        assert_eq!(switched["max_completion_tokens"], 16);
        assert!(switched.get("max_tokens").is_none());
        assert!(adapt_chat_completion_rejection(&switched, 400, forward).is_none());

        let completion = json!({"model":"gpt-6.2-sol","max_completion_tokens":128});
        let backward = "Unsupported parameter: 'max_completion_tokens' is not supported with this model. Use 'max_tokens' instead.";
        let restored = adapt_chat_completion_rejection(&completion, 400, backward).unwrap();
        assert_eq!(restored["max_tokens"], 128);
        assert!(restored.get("max_completion_tokens").is_none());

        let overflow = "HTTP 400 context_length_exceeded: Maximum context length exceeded";
        assert!(adapt_chat_completion_rejection(&max_tokens, 400, overflow).is_none());
        for status in [401_u16, 403, 429, 500, 503] {
            assert!(adapt_chat_completion_rejection(&max_tokens, status, forward).is_none());
        }
    }

    #[test]
    fn openai_api_key_responses_keeps_tools_reasoning_and_output_limit() {
        let options = GenerationOptions {
            supports_reasoning: true,
            effort: "high".into(),
            max_output_tokens: Some(128.),
            ..GenerationOptions::default()
        };
        let messages = vec![json!({"role":"user","content":"hi"})];
        let tools = vec![json!({
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Read",
                "parameters": {"type": "object", "properties": {}}
            }
        })];
        let body = encode_runtime(
            Wire::Responses,
            &WireInput {
                model: "gpt-6.2-sol",
                system: "sys",
                stable_system: None,
                messages: &messages,
                tools: Some(&tools),
                options: &options,
            },
        )
        .unwrap();
        assert_eq!(body["max_output_tokens"], 128);
        assert_eq!(body["tools"][0]["name"], "read_file");
        assert_eq!(body["reasoning"]["effort"], "high");
        assert!(body.get("max_tokens").is_none());
        assert!(body.get("max_completion_tokens").is_none());
    }
}

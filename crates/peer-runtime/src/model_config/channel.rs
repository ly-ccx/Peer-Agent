//! Channel data selects a wire; wire implementations own request dialects.
//! This module never loads credentials, dispatches a request, or grants tools.
use crate::model::{
    ModelError,
    wire::{GenerationOptions, Wire},
};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::{Value, json};
use std::sync::OnceLock;
mod go;

pub(super) fn go_wire_for_model(model: &str) -> &'static str {
    go::wire(model)
}

pub(super) fn go_base_url(wire: Wire, configured: &str, default: &str) -> String {
    go::base_url(wire, configured, default)
}

pub(super) fn go_reasoning(wire: &str, model: &str, flat: &Value) -> Result<Value, ModelError> {
    go::reasoning(wire, model, flat)
}

pub(super) fn go_headers(
    wire: Wire,
    flat: &Value,
) -> Result<serde_json::Map<String, Value>, ModelError> {
    go::headers(wire, flat)
}

pub(super) struct Channel {
    pub wire: Wire,
    pub endpoint: String,
    pub provider: String,
    pub generation: GenerationOptions,
    pub headers: HeaderMap,
    pub context_window_override: Option<u64>,
}
fn registry() -> &'static Value {
    static DATA: OnceLock<Value> = OnceLock::new();
    DATA.get_or_init(|| {
        serde_json::from_str(include_str!(
            "../../../../packages/protocol/contracts/native-cli/model-channel-registry.json"
        ))
        .expect("verified channel contract")
    })
}
fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v[key].as_str().filter(|s| !s.is_empty())
}
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|v| v != 0.),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}
fn normalized_map(v: &Value) -> Option<Value> {
    let mut map = serde_json::Map::new();
    for (name, value) in v.as_object()? {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let value = match value {
            Value::String(s) if !s.trim().is_empty() => json!(s.trim()),
            Value::Number(_) => value.clone(),
            _ => continue,
        };
        map.insert(name.into(), value);
    }
    (!map.is_empty()).then_some(Value::Object(map))
}
fn insert_header(headers: &mut HeaderMap, name: &str, value: &str) -> Result<(), ModelError> {
    let name = HeaderName::from_bytes(name.as_bytes())
        .map_err(|_| ModelError::new("model_header_invalid"))?;
    let value = if let Some(existing) = headers.get(&name) {
        format!(
            "{}, {value}",
            existing
                .to_str()
                .map_err(|_| ModelError::new("model_header_invalid"))?
        )
    } else {
        value.into()
    };
    let mut value =
        HeaderValue::from_str(&value).map_err(|_| ModelError::new("model_header_invalid"))?;
    // Custom headers can themselves contain credentials. Debug formatting must
    // never reveal them, including headers not named Authorization.
    value.set_sensitive(true);
    headers.insert(name, value);
    Ok(())
}
fn headers(
    descriptor: &Value,
    flat: &Value,
    wire: Wire,
    is_go: bool,
    auth: &str,
    omit_responses_beta: bool,
) -> Result<HeaderMap, ModelError> {
    // JS object merging replaces exact spelling first; the HTTP Headers seam
    // then combines distinct spellings of one case-insensitive name.
    let mut raw = serde_json::Map::new();
    // ChatGPT Codex and other Responses gateways still send the beta header.
    // Official api.openai.com/v1/responses is GA and does not use it.
    if wire == Wire::Responses && !omit_responses_beta {
        raw.insert("OpenAI-Beta".into(), json!("responses=experimental"));
    }
    if wire == Wire::Anthropic {
        raw.insert("anthropic-version".into(), json!("2023-06-01"));
    }
    for (name, value) in descriptor["headers"].as_object().into_iter().flatten() {
        raw.insert(name.clone(), value.clone());
    }
    if let Some(provider) = crate::model_oauth::provider(auth) {
        for (name, value) in provider["headers"].as_object().into_iter().flatten() {
            raw.insert(name.clone(), value.clone());
        }
    }
    if is_go {
        raw.extend(go::headers(wire, flat)?);
    }
    let empty = json!({});
    let custom = flat
        .get("customHeaders")
        .filter(|v| !v.is_null())
        .unwrap_or(&empty)
        .as_object()
        .ok_or(ModelError::new("model_header_invalid"))?;
    let mut bytes = 0usize;
    if custom.len() > 32 {
        return Err(ModelError::new("model_header_limit"));
    }
    for (name, value) in custom {
        let normalized = name.trim().to_ascii_lowercase();
        if registry()["protectedHeaders"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == &normalized)
            || matches!(
                normalized.as_str(),
                "host"
                    | "content-length"
                    | "transfer-encoding"
                    | "connection"
                    | "te"
                    | "trailer"
                    | "upgrade"
                    | "proxy-authorization"
                    | "proxy-connection"
            )
        {
            return Err(ModelError::new("model_header_protected"));
        }
        // Validate names even for empty/null values, as the existing registry does.
        HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| ModelError::new("model_header_invalid"))?;
        if value.is_null() || value == "" {
            continue;
        }
        let value = match value {
            Value::String(s) => s.clone(),
            Value::Number(_) | Value::Bool(_) => value.to_string(),
            _ => return Err(ModelError::new("model_header_invalid")),
        };
        bytes += name.len() + value.len();
        if value.len() > 8192 || bytes > 32768 {
            return Err(ModelError::new("model_header_limit"));
        }
        raw.insert(name.clone(), json!(value));
    }
    let mut headers = HeaderMap::new();
    for (name, value) in raw {
        insert_header(
            &mut headers,
            &name,
            value
                .as_str()
                .ok_or(ModelError::new("model_header_invalid"))?,
        )?;
    }
    Ok(headers)
}
fn descriptor(flat: &Value) -> Result<(&str, &'static Value), ModelError> {
    let provider = text(flat, "channelId")
        .unwrap_or_else(|| {
            if flat["providerType"] == "openai" && flat["authMethod"] == "oauth_chatgpt" {
                "openai"
            } else if flat["provider"] == "anthropic" {
                "anthropic"
            } else {
                "openai-compatible"
            }
        })
        .trim();
    let provider = go::normalize(provider);
    let d = registry()["descriptors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == provider)
        .ok_or(ModelError::new("native_model_channel_unsupported"))?;
    Ok((provider, d))
}
fn auth_method<'a>(flat: &'a Value, d: &Value) -> Result<&'a str, ModelError> {
    let auth = text(flat, "authMethod").unwrap_or("api_key");
    if (auth != "api_key" && crate::model_oauth::provider(auth).is_none())
        || d["authMethods"][auth].is_null()
    {
        return Err(ModelError::new("native_model_auth_unsupported"));
    }
    Ok(auth)
}
pub(super) fn account_auth(flat: &Value) -> Result<String, ModelError> {
    let (_, d) = descriptor(flat)?;
    let auth = auth_method(flat, d)?;
    if crate::model_oauth::provider(auth).is_none() {
        return Err(ModelError::new("native_model_auth_unsupported"));
    }
    Ok(auth.into())
}

/// Official Chat Completions rejects function tools together with any reasoning
/// effort for these models. Keep one Responses wire for the whole session.
pub(crate) fn openai_official_requires_responses(model: &str) -> bool {
    let normalized = model.trim().to_ascii_lowercase();
    let id = normalized
        .rsplit('/')
        .next()
        .unwrap_or(normalized.as_str())
        .trim();
    if id.is_empty() {
        return false;
    }
    if id.starts_with("gpt-6") || id.starts_with("codex-") {
        return true;
    }
    if id.starts_with("o3-pro") || id.starts_with("o1-pro") {
        return true;
    }
    let Some(rest) = id.strip_prefix("gpt-5") else {
        return false;
    };
    // gpt-5*-codex* and gpt-5*-pro*, including dated snapshots.
    rest.split('-').any(|part| {
        let part = part.trim();
        !part.is_empty() && (part.starts_with("codex") || part.starts_with("pro"))
    })
}

fn official_openai_api_base(base: &str) -> bool {
    reqwest::Url::parse(base.trim())
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .is_some_and(|host| host.eq_ignore_ascii_case("api.openai.com"))
}

fn select_wire_name<'a>(
    flat: &'a Value,
    provider: &str,
    auth: &str,
    model: &str,
    descriptor: &'static Value,
    is_go: bool,
    route_base: Option<&str>,
) -> Result<&'a str, ModelError> {
    if let Some(name) = text(flat, "wireOverride").or_else(|| text(flat, "wire")) {
        return Ok(name);
    }
    if is_go {
        return Ok(go::wire(model));
    }
    if provider == "openai"
        && auth == "api_key"
        && route_base.is_some_and(official_openai_api_base)
        && openai_official_requires_responses(model)
    {
        return Ok("openai-responses");
    }
    text(&descriptor["authMethods"][auth], "wire")
        .or_else(|| text(descriptor, "defaultWire"))
        .ok_or(ModelError::new("native_model_channel_unsupported"))
}

/// The Codex catalog also describes client modes. These cannot be passed
/// as a plain reasoning.effort by the native Responses encoder.
fn responses_efforts(flat: &Value) -> bool {
    let Some(model @ ("gpt-6.3-astra" | "gpt-6.2-sol")) = text(flat, "model") else {
        return false;
    };
    let Ok((provider, d)) = descriptor(flat) else {
        return false;
    };
    let Ok(auth) = auth_method(flat, d) else {
        return false;
    };
    let base = text(flat, "baseUrl").or_else(|| text(&d["defaults"], "baseUrl"));
    (auth == "oauth_chatgpt"
        || (provider == "openai"
            && auth == "api_key"
            && base.is_some_and(official_openai_api_base)))
        && matches!(
            select_wire_name(flat, provider, auth, model, d, false, base),
            Ok("openai-responses")
        )
}

pub(super) fn client_mode(effort: &str, map: Option<&Value>) -> bool {
    let unsupported = |value: &str| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "persistent" | "ultra"
        )
    };
    let mapped = map.and_then(|m| {
        m.get(effort).filter(|v| !v.is_null()).or_else(|| {
            if effort == "default" {
                m.get("medium")
            } else {
                None
            }
        })
    });
    unsupported(effort) || mapped.and_then(Value::as_str).is_some_and(unsupported)
}

pub(crate) fn unsupported_client_mode(flat: &Value, effort: &str) -> bool {
    responses_efforts(flat)
        && client_mode(effort, normalized_map(&flat["reasoningEffortMap"]).as_ref())
}

/// Only touch a view or a transient catalog row, never the saved model.
pub(crate) fn project_native_efforts(row: &mut Value) {
    if !responses_efforts(row) {
        return;
    }
    let map = normalized_map(&row["reasoningEffortMap"]);
    let allowed = |s: &str| !client_mode(s.trim(), map.as_ref());
    let Some(obj) = row.as_object_mut() else {
        return;
    };
    for key in ["reasoningEffortValues", "reasoningEffortLevels"] {
        if let Some(entries) = obj.get_mut(key).and_then(Value::as_array_mut) {
            let declared = entries
                .iter()
                .any(|s| s.as_str().is_some_and(|s| !s.trim().is_empty()));
            entries.retain(|entry| entry.as_str().is_none_or(allowed));
            if declared
                && !entries
                    .iter()
                    .any(|s| s.as_str().is_some_and(|s| !s.trim().is_empty()))
            {
                entries.push(json!("off"));
            }
        }
    }
    if obj
        .get("reasoningDefaultEffort")
        .and_then(Value::as_str)
        .is_some_and(|s| !allowed(s))
    {
        obj.remove("reasoningDefaultEffort");
    }
}

/// Only an exact provider/model/endpoint combination may opt into a paid tier.
pub fn supports_fast_channel(flat: &Value) -> bool {
    let Ok((provider, descriptor)) = descriptor(flat) else {
        return false;
    };
    let Ok(auth) = auth_method(flat, descriptor) else {
        return false;
    };
    if matches!(auth, "oauth_chatgpt" | "oauth_grok") {
        return true;
    }
    let Some(model) = text(flat, "model") else {
        return false;
    };
    let Some(base) = text(flat, "baseUrl").or_else(|| text(&descriptor["defaults"], "baseUrl"))
    else {
        return false;
    };
    let Ok(url) = reqwest::Url::parse(base) else {
        return false;
    };
    if auth != "api_key"
        || url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return false;
    }
    let wire = select_wire_name(flat, provider, auth, model, descriptor, false, Some(base));
    match provider {
        "openai" => {
            official_openai_api_base(base)
                && url.path().trim_end_matches('/') == "/v1"
                && match model {
                    // Published Responses API IDs only. Do not infer paid support
                    // from a family prefix, an OAuth catalog or a custom gateway.
                    "gpt-6.3-astra" | "gpt-6.2-sol" => matches!(wire, Ok("openai-responses")),
                    "gpt-5.5" | "gpt-5.4" | "gpt-5.4-2026-03-05" | "gpt-5.4-mini" | "gpt-5.2"
                    | "gpt-5.1" | "gpt-5" | "gpt-5-mini" | "gpt-4.1" | "gpt-4.1-mini"
                    | "gpt-4o" | "gpt-4o-mini" => {
                        matches!(wire, Ok("openai-chat" | "openai-responses"))
                    }
                    _ => false,
                }
        }
        "anthropic" => {
            url.host_str() == Some("api.anthropic.com")
                && url.path() == "/"
                && matches!(wire, Ok("anthropic-messages"))
                && matches!(
                    model,
                    "claude-opus-5" | "claude-opus-5-5" | "claude-fable-5-2" | "claude-mythos-5-2"
                )
        }
        _ => false,
    }
}

pub(super) fn resolve(flat: &Value, selected: &Value) -> Result<Channel, ModelError> {
    let (provider, d) = descriptor(flat)?;
    let is_go = provider == "opencode-go";
    let auth = auth_method(flat, d)?;
    let oauth = crate::model_oauth::provider(auth);
    let model = text(flat, "model").ok_or(ModelError::new("model_selection_invalid"))?;
    let route_base = oauth
        .and_then(|v| v["baseUrl"].as_str())
        .or_else(|| text(flat, "baseUrl"))
        .or_else(|| text(&d["defaults"], "baseUrl"));
    let wire_name = select_wire_name(flat, provider, auth, model, d, is_go, route_base)?;
    if oauth.is_some() && wire_name != d["authMethods"][auth]["wire"].as_str().unwrap() {
        return Err(ModelError::new("native_model_channel_unsupported"));
    }
    if !d["allowedWires"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v == wire_name)
    {
        return Err(ModelError::new("native_model_channel_unsupported"));
    }
    let wire: Wire = serde_json::from_value(json!(wire_name))
        .map_err(|_| ModelError::new("native_model_channel_unsupported"))?;
    let base = oauth
        .and_then(|v| v["baseUrl"].as_str())
        .or_else(|| text(flat, "baseUrl"))
        .or_else(|| text(&d["defaults"], "baseUrl"))
        .ok_or(ModelError::new("model_endpoint_invalid"))?
        .trim_end_matches('/');
    let base = if is_go {
        go::base_url(wire, base, d["defaults"]["baseUrl"].as_str().unwrap())
    } else {
        base.into()
    };
    let endpoint = match wire {
        Wire::Chat => format!("{base}/chat/completions"),
        Wire::Responses => format!("{base}/responses"),
        Wire::Anthropic => format!("{base}/v1/messages"),
        Wire::Gemini => {
            let model = model.strip_prefix("models/").unwrap_or(model);
            if model.is_empty() || model.contains(['?', '#', '\\', '/', '%']) {
                return Err(ModelError::new("model_selection_invalid"));
            }
            format!("{base}/models/{model}:streamGenerateContent?alt=sse")
        }
    };
    let mut reasoning = if is_go {
        go::reasoning(wire_name, model, flat)?
    } else {
        d["capabilities"]["reasoning"].clone()
    };
    if !is_go && let Some(value) = flat.get("supportsReasoning") {
        reasoning["supported"] = json!(truthy(value));
        if !truthy(value) {
            reasoning["paramStyle"] = json!("none");
        }
    }
    if !is_go && let Some(style) = text(flat, "reasoningParamStyle") {
        reasoning["paramStyle"] = json!(style);
        reasoning["supported"] = json!(style != "none");
    }
    let effort = selected["reasoningEffort"].as_str().unwrap_or("default");
    // A configured subscription model can be newer than the bundled registry.
    // Its identifier is data, never a URL component or a lookup-based admission rule.
    if auth == "oauth_chatgpt" && flat["model"].as_str() != Some(model) {
        return Err(ModelError::new("model_selection_invalid"));
    }
    if unsupported_client_mode(flat, effort) {
        return Err(ModelError::new("model_effort_unsupported"));
    }
    if effort.len() > 64 {
        return Err(ModelError::new("model_generation_invalid"));
    }
    let generation = GenerationOptions {
        supports_vision: flat
            .get("supportsVision")
            .or_else(|| oauth.and_then(|o| o.get("supportsVision")))
            .and_then(Value::as_bool)
            .unwrap_or(false),
        privacy_mode: flat["privacyMode"] == true,
        effort: effort.into(),
        supports_reasoning: reasoning["supported"] == true,
        reasoning_param_style: text(&reasoning, "paramStyle").map(str::to_owned),
        reasoning_effort_map: if is_go {
            reasoning.get("effortMap").cloned()
        } else {
            normalized_map(&flat["reasoningEffortMap"])
                .or_else(|| reasoning.get("effortMap").cloned())
        },
        // null is undeclared metadata, not a user request to disable caching.
        prompt_caching: Some(
            flat.get("supportsPromptCaching")
                .filter(|v| !v.is_null())
                .map(truthy)
                .unwrap_or(d["capabilities"]["promptCache"] != false),
        ),
        max_output_tokens: flat["maxOutputTokens"].as_f64(),
        fast_mode: selected["fastMode"] == true && supports_fast_channel(flat),
        auth_method: oauth.is_some().then(|| auth.to_owned()),
        omit_max_output_tokens: matches!(auth, "oauth_chatgpt" | "oauth_grok"),
        ..GenerationOptions::default()
    };
    let mut request_headers = headers(d, flat, wire, is_go, auth, official_openai_api_base(&base))?;
    if generation.fast_mode && wire == Wire::Anthropic && model == "claude-opus-5" {
        insert_header(
            &mut request_headers,
            "anthropic-beta",
            "fast-mode-2026-02-01",
        )?;
    }
    Ok(Channel {
        wire,
        endpoint,
        provider: provider.into(),
        generation,
        headers: request_headers,
        context_window_override: crate::model_oauth::context_window(
            auth,
            model,
            &flat["modelOptionValues"],
        )?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        CancellationToken,
        model::{ModelConfig, NativeModel},
    };
    use std::{
        io::{Read, Write},
        net::TcpListener,
        time::{Duration, Instant},
    };

    fn flat(model: &str, base_url: Option<&str>, wire: Option<&str>) -> Value {
        let mut value = json!({
            "channelId": "openai",
            "authMethod": "api_key",
            "model": model,
            "supportsReasoning": true,
            "supportsVision": true,
            "maxOutputTokens": 128000,
        });
        if let Some(base_url) = base_url {
            value["baseUrl"] = json!(base_url);
        }
        if let Some(wire) = wire {
            value["wireOverride"] = json!(wire);
        }
        value
    }

    #[test]
    fn peer_responses_keeps_client_modes_out_of_catalog_and_wire() {
        let home = tempfile::tempdir().unwrap();
        for auth in ["api_key", "oauth_chatgpt"] {
            let mut row = flat("gpt-6.3-astra", Some("https://api.openai.com/v1"), None);
            row["id"] = json!("official");
            row["authMethod"] = json!(auth);
            row["apiKeyConfigured"] = json!(true);
            row["oauthConfigured"] = json!(true);
            row["reasoningDefaultEffort"] = json!("persistent");
            row["reasoningEffortLevels"] =
                json!(["low", "high", "xhigh", "max", "ultra", "persistent"]);
            row["reasoningEffortValues"] = json!([
                "low",
                "medium",
                "high",
                "xhigh",
                "max",
                "ultra",
                "persistent"
            ]);
            let levels = json!(["low", "medium", "high", "xhigh", "max"]);
            let view = crate::model_config::crud::to_view(home.path(), &row);
            assert_eq!(view["reasoningEffortValues"], levels);
            assert_ne!(view["reasoningDefaultEffort"], "persistent");
            let catalog = crate::model_catalog::project(&json!([row])).unwrap();
            assert_eq!(catalog.len(), 1);
            assert_eq!(json!(catalog[0].supported_reasoning_efforts), levels);
            assert_ne!(catalog[0].default_reasoning_effort, "persistent");
            assert_eq!(row["reasoningEffortValues"].as_array().unwrap().len(), 7);
            for effort in ["persistent", "ultra", "PERSISTENT"] {
                assert!(resolve(&row, &json!({"reasoningEffort":effort})).is_err());
            }
            assert!(resolve(&row, &json!({"reasoningEffort":"max"})).is_ok());
            row["reasoningEffortMap"] = json!({"medium":"persistent","max":"ultra"});
            for effort in ["medium", "default", "max"] {
                assert!(resolve(&row, &json!({"reasoningEffort":effort})).is_err());
            }
            let view = crate::model_config::crud::to_view(home.path(), &row);
            assert_eq!(
                view["reasoningEffortValues"],
                json!(["low", "high", "xhigh"])
            );
            if auth == "api_key" {
                row["baseUrl"] = json!("https://custom.invalid/v1");
                assert_eq!(
                    crate::model_config::crud::to_view(home.path(), &row)["reasoningEffortValues"],
                    row["reasoningEffortValues"]
                );
                assert!(resolve(&row, &json!({"reasoningEffort":"persistent"})).is_ok());
            }
        }
    }

    #[test]
    fn official_api_preserves_each_effort_without_enabling_fast_by_default() {
        use crate::model::wire::{WireInput, encode_runtime};
        for model in ["gpt-6.3-astra", "gpt-6.2-sol"] {
            let mut row = flat(model, Some("https://api.openai.com/v1"), None);
            row["reasoningEffortLevels"] = json!(["off", "low", "default", "high", "xhigh"]);
            row["reasoningEffortValues"] = json!(["low", "medium", "high", "xhigh", "max"]);
            for effort in ["low", "medium", "high", "xhigh", "max"] {
                for fast in [None, Some(false), Some(true)] {
                    let mut selection = json!({"reasoningEffort": effort});
                    if let Some(enabled) = fast {
                        selection["fastMode"] = json!(enabled);
                    }
                    let ch = resolve(&row, &selection).unwrap();
                    assert!(matches!(ch.wire, Wire::Responses));
                    let body = encode_runtime(
                        ch.wire,
                        &WireInput {
                            model,
                            system: "",
                            stable_system: None,
                            messages: &[json!({"role":"user","content":"ping"})],
                            tools: None,
                            options: &ch.generation,
                        },
                    )
                    .unwrap();
                    assert_eq!(body["reasoning"]["effort"], effort, "{model} {effort}");
                    assert_eq!(body["model"], model);
                    assert_eq!(
                        body.get("service_tier").and_then(Value::as_str),
                        fast.filter(|on| *on).map(|_| "priority"),
                        "{model} {fast:?}"
                    );
                }
            }
            for denied in [
                flat(model, Some("https://gateway.invalid/v1"), None),
                flat(model, Some("https://api.openai.com/v1/other"), None),
                flat(
                    model,
                    Some("https://api.openai.com/v1"),
                    Some("openai-chat"),
                ),
                flat(&format!("{model}-custom"), None, None),
                flat(&format!("other/{model}"), None, None),
            ] {
                assert!(!supports_fast_channel(&denied));
            }
        }
    }

    #[test]
    fn fast_mode_wire_is_scoped_to_provider_model_and_endpoint() {
        use crate::model::wire::{WireInput, encode_runtime};
        for (channel, model, base, wire, capable) in [
            (
                "openai",
                "gpt-5.4",
                "https://api.openai.com/v1",
                "openai-chat",
                true,
            ),
            (
                "openai",
                "gpt-5.4",
                "https://api.openai.com/v1",
                "openai-responses",
                true,
            ),
            (
                "openai",
                "gpt-5.4",
                "https://api.openai.com.evil.example/v1",
                "openai-chat",
                false,
            ),
            (
                "openai",
                "unknown",
                "https://api.openai.com/v1",
                "openai-chat",
                false,
            ),
            (
                "anthropic",
                "claude-opus-5",
                "https://api.anthropic.com",
                "anthropic-messages",
                true,
            ),
            (
                "anthropic",
                "claude-opus-5",
                "http://api.anthropic.com",
                "anthropic-messages",
                false,
            ),
            (
                "anthropic",
                "claude-opus-4-6",
                "https://api.anthropic.com",
                "anthropic-messages",
                false,
            ),
        ] {
            for on in [true, false] {
                let mut row = flat(model, Some(base), Some(wire));
                row["channelId"] = json!(channel);
                let ch = resolve(&row, &json!({"fastMode":on})).unwrap();
                let body = encode_runtime(
                    ch.wire,
                    &WireInput {
                        model,
                        system: "",
                        stable_system: None,
                        messages: &[json!({"role":"user","content":"ping"})],
                        tools: None,
                        options: &ch.generation,
                    },
                )
                .unwrap();
                let bytes = serde_json::to_string(&body).unwrap();
                let fast = capable && on;
                assert_eq!(
                    bytes.contains(r#""service_tier":"priority""#),
                    fast && channel == "openai",
                    "{bytes}"
                );
                assert_eq!(
                    bytes.contains(r#""speed":"fast""#),
                    fast && channel == "anthropic",
                    "{bytes}"
                );
                assert_eq!(
                    ch.headers
                        .get("anthropic-beta")
                        .is_some_and(|h| h.to_str().unwrap().contains("fast-mode-2026-02-01")),
                    fast && channel == "anthropic"
                );
            }
        }
    }

    #[test]
    fn chatgpt_unknown_safe_ids_keep_their_model_effort_and_fixed_origin() {
        let mut row = flat("gpt-6.9-future", Some("https://untrusted.invalid"), None);
        row["authMethod"] = json!("oauth_chatgpt");
        let result = resolve(&row, &json!({"reasoningEffort":"persistent"})).unwrap();
        assert_eq!(
            result.endpoint,
            "https://chatgpt.com/backend-api/codex/responses"
        );
        assert_eq!(result.context_window_override, Some(128000));
        assert_eq!(result.generation.effort, "persistent");
        for id in ["bad/name", "bad id", "../bad", "bad\n"] {
            row["model"] = json!(id);
            assert!(resolve(&row, &json!({})).is_err());
        }
    }

    #[test]
    fn official_openai_routes_responses_only_models_without_touching_proxies() {
        for model in [
            "gpt-6.2-sol",
            "gpt-6.2-astra",
            "gpt-5.2-codex",
            "codex-mini",
            "o3-pro",
            "o1-pro",
        ] {
            let channel = resolve(
                &flat(model, Some("https://api.openai.com/v1"), None),
                &json!({"reasoningEffort":"high"}),
            )
            .unwrap();
            assert_eq!(channel.wire, Wire::Responses, "{model}");
            assert_eq!(
                channel.endpoint, "https://api.openai.com/v1/responses",
                "{model}"
            );
            assert!(channel.headers.get("OpenAI-Beta").is_none(), "{model}");
        }
        let default_base = resolve(
            &flat("gpt-6.2-sol", None, None),
            &json!({"reasoningEffort":"max"}),
        )
        .unwrap();
        assert_eq!(default_base.endpoint, "https://api.openai.com/v1/responses");
        assert_eq!(default_base.generation.effort, "max");

        let chat = resolve(
            &flat("gpt-4o", Some("https://API.OPENAI.COM/v1"), None),
            &json!({}),
        )
        .unwrap();
        assert_eq!(chat.wire, Wire::Chat);
        assert_eq!(chat.endpoint, "https://API.OPENAI.COM/v1/chat/completions");

        for (channel_id, base) in [
            ("openai", "https://proxy.example/v1"),
            ("openai", "https://api.openai.com.evil.example/v1"),
            ("openai-compatible", "https://api.openai.com/v1"),
        ] {
            let mut row = flat("gpt-6.2-sol", Some(base), None);
            row["channelId"] = json!(channel_id);
            let channel = resolve(&row, &json!({"reasoningEffort":"high"})).unwrap();
            assert_eq!(channel.wire, Wire::Chat, "{channel_id} {base}");
            assert!(
                channel.endpoint.ends_with("/chat/completions"),
                "{channel_id} {base}"
            );
        }

        let forced = resolve(
            &flat(
                "gpt-6.2-sol",
                Some("https://api.openai.com/v1"),
                Some("openai-chat"),
            ),
            &json!({}),
        )
        .unwrap();
        assert_eq!(forced.wire, Wire::Chat);
        assert_eq!(
            forced.endpoint,
            "https://api.openai.com/v1/chat/completions"
        );
        let mut compatible = flat(
            "gpt-4o",
            Some("https://api.openai.com/v1"),
            Some("openai-responses"),
        );
        compatible["channelId"] = json!("openai-compatible");
        let compatible = resolve(&compatible, &json!({})).unwrap();
        assert_eq!(compatible.wire, Wire::Responses);
        assert!(compatible.headers.get("OpenAI-Beta").is_none());
        let gateway = resolve(
            &{
                let mut row = flat(
                    "gpt-4o",
                    Some("https://gateway.example/v1"),
                    Some("openai-responses"),
                );
                row["channelId"] = json!("openai-compatible");
                row
            },
            &json!({}),
        )
        .unwrap();
        assert_eq!(
            gateway
                .headers
                .get("OpenAI-Beta")
                .and_then(|value| value.to_str().ok()),
            Some("responses=experimental")
        );
        assert!(!openai_official_requires_responses("gpt-5.4"));
        assert!(!openai_official_requires_responses("o3-mini"));
        assert!(openai_official_requires_responses("openai/gpt-6.2-sol"));
    }

    #[tokio::test]
    async fn official_gpt6_responses_request_reaches_a_local_fixture() {
        let channel = resolve(
            &flat("gpt-6.2-sol", Some("https://api.openai.com/v1"), None),
            &json!({"reasoningEffort":"high"}),
        )
        .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (send, capture) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            listener.set_nonblocking(true).unwrap();
            let (mut socket, _) = loop {
                match listener.accept() {
                    Ok(pair) => break pair,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && Instant::now() < deadline =>
                    {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(error) => panic!("fixture accept: {error}"),
                }
            };
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut headers = Vec::new();
            let mut byte = [0];
            while !headers.ends_with(b"\r\n\r\n") {
                socket.read_exact(&mut byte).unwrap();
                headers.push(byte[0]);
                assert!(headers.len() < 65536);
            }
            let header_text = String::from_utf8(headers).unwrap();
            let size = header_text
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|s| s.trim().parse::<usize>().unwrap())
                })
                .unwrap();
            let mut body = vec![0; size];
            socket.read_exact(&mut body).unwrap();
            let stream = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"ok\"}]}],\"usage\":{\"input_tokens\":1,\"output_tokens\":1,\"total_tokens\":2}}}\n\n";
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{stream}", stream.len()).unwrap();
            send.send((header_text, body)).unwrap();
        });
        let model = NativeModel::new(
            ModelConfig {
                endpoint: format!("http://{address}/v1/responses"),
                model: "gpt-6.2-sol".into(),
                provider: "openai".into(),
                wire: channel.wire,
                generation: channel.generation.clone(),
            },
            None,
            Duration::from_secs(5),
        )
        .unwrap()
        .with_headers(channel.headers.clone());
        let history = json!({"messages":[{"role":"user","content":[
            {"type":"text","text":"see"},
            {"type":"image_url","image_url":{"url":"data:image/png;base64,AA=="}}
        ]}]});
        let tools = json!([{"type":"function","function":{
            "name":"read_file","description":"Read","parameters":{"type":"object","properties":{}}
        }}]);
        let turn = model
            .turn("Stay local.", &history, &tools, &CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(turn.content, "ok");
        let (headers, body) = capture.await.unwrap();
        let headers = headers.to_ascii_lowercase();
        assert!(
            headers.starts_with("post /v1/responses http/1.1"),
            "{headers}"
        );
        assert!(!headers.contains("openai-beta:"));
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["model"], "gpt-6.2-sol");
        assert_eq!(body["reasoning"]["effort"], "high");
        assert_eq!(body["max_output_tokens"], 128000);
        assert_eq!(body["store"], false);
        assert_eq!(body["stream"], true);
        assert_eq!(body["tool_choice"], "auto");
        assert_eq!(body["parallel_tool_calls"], true);
        assert!(body.get("reasoning_effort").is_none());
        assert_eq!(body["tools"][0]["type"], "function");
        assert_eq!(body["tools"][0]["strict"], false);
        assert_eq!(body["tools"][0]["name"], "read_file");
        assert_eq!(body["input"][0]["content"][1]["type"], "input_image");
        assert_eq!(
            body["input"][0]["content"][1]["image_url"],
            "data:image/png;base64,AA=="
        );
        assert!(
            body["instructions"]
                .as_str()
                .unwrap()
                .contains("Stay local.")
        );

        let astra = resolve(
            &flat("gpt-6.2-astra", Some("https://api.openai.com/v1"), None),
            &json!({"reasoningEffort":"max"}),
        )
        .unwrap();
        assert_eq!(astra.wire, Wire::Responses);
        let messages = history["messages"].as_array().unwrap().clone();
        let encoded = crate::model::wire::encode_runtime(
            astra.wire,
            &crate::model::wire::WireInput {
                model: "gpt-6.2-astra",
                system: "sys",
                stable_system: None,
                messages: &messages,
                tools: tools.as_array().map(Vec::as_slice),
                options: &astra.generation,
            },
        )
        .unwrap();
        assert_eq!(encoded["reasoning"]["effort"], "max");
        assert!(encoded.get("reasoning_effort").is_none());
        assert_eq!(encoded["input"][0]["content"][1]["type"], "input_image");
    }
}

#[cfg(test)]
#[test]
fn semantic_binding_matches_effective_custom_header_order_and_numeric_bytes() {
    let sent = |flat: &Value| {
        let rendered = headers(&json!({}), flat, Wire::Chat, false, "api_key", false).unwrap();
        rendered.get("x-test").unwrap().as_bytes().to_vec()
    };
    let positive = json!({"customHeaders":{"X-Test":0.0,"x-test":"tail"}});
    let negative = json!({"customHeaders":{"X-Test":-0.0,"x-test":"tail"}});
    let reversed = json!({"customHeaders":{"x-test":"tail","X-Test":0.0}});
    assert_eq!(sent(&positive), b"0.0, tail");
    assert_eq!(sent(&negative), b"-0.0, tail");
    assert_eq!(sent(&reversed), b"tail, 0.0");
    for other in [negative, reversed] {
        assert_eq!(
            peer_protocol::same_model_config(&positive, &other),
            Ok(false)
        );
    }
}

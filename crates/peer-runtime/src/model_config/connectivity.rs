//! Provider connectivity test & 5-stage diagnostic enrichment.
//!
//! Reuses `Network` (system proxy + trusted roots) and `HelperClient` Vault without
//! ever exposing secrets in diagnostics, errors, or persisted metadata.
use super::{
    catalog_data::{is_oauth_auth_method, resolve_channel_view, retired_model_config_code},
    crud::{
        derive_oauth_status, group_key, now_iso, now_ms, read_group_api_key, read_normalized_items,
    },
};
use crate::{CancellationToken, model::gemini_error, network::Network};
use regex::Regex;
use reqwest::{
    Url,
    header::{HeaderMap, HeaderName, HeaderValue},
};
use serde_json::{Map, Value, json};
use std::{
    path::Path,
    sync::LazyLock,
    time::{Duration, Instant},
};

const OPENAI_COMPLETION_TOKEN_PROBE: u64 = 16;
const MIN_HEADER_SECRET_LENGTH: usize = 8;
const TEST_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_TEST_BODY_BYTES: usize = 256 * 1024;

static BEARER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)Bearer\s+[A-Za-z0-9._\-]+").expect("bearer regex"));
static SK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\bsk-[A-Za-z0-9_-]{8,}").expect("sk regex"));
static YA29_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"ya29\.[A-Za-z0-9._\-]+").expect("ya29 regex"));
static HTTP_BAD_REQ_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bhttp\s*(?:400|422)\b").expect("http 400 regex"));
static HTTP_RESPONDED_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bhttp\s*(?:400|401|403|404|422|429)\b").expect("http regex"));

pub fn sanitize_diagnostic_detail(detail: &str) -> String {
    let s = BEARER_RE.replace_all(detail, "Bearer ***");
    let s = SK_RE.replace_all(&s, "sk-***");
    let s = YA29_RE.replace_all(&s, "ya29.***");
    s.chars().take(500).collect()
}

fn redact_test_credential(text: &str, secrets: &[String]) -> String {
    let mut output = text.to_owned();
    for secret in secrets {
        if !secret.is_empty() {
            output = output.replace(secret, "[redacted]");
        }
    }
    output
}

fn connection_test_secrets(api_key: &str, custom_headers: Option<&Value>) -> Vec<String> {
    let mut list = Vec::new();
    if !api_key.is_empty() {
        list.push(api_key.to_owned());
    }
    if let Some(obj) = custom_headers.and_then(Value::as_object) {
        for val in obj.values() {
            let s = match val {
                Value::String(s) => s.clone(),
                Value::Number(_) | Value::Bool(_) => val.to_string(),
                _ => continue,
            };
            if s.len() >= MIN_HEADER_SECRET_LENGTH {
                list.push(s);
            }
        }
    }
    list.sort_by_key(|s| std::cmp::Reverse(s.len()));
    list
}

fn stage(id: &str, status: &str, title: &str, duration_ms: Option<u64>) -> Value {
    let mut obj = Map::new();
    obj.insert("id".into(), json!(id));
    obj.insert("status".into(), json!(status));
    obj.insert("title".into(), json!(title));
    if let Some(ms) = duration_ms {
        obj.insert("durationMs".into(), json!(ms));
    }
    Value::Object(obj)
}

pub fn classify_provider_error(error: &str) -> &'static str {
    let text = error.to_ascii_lowercase();
    if text.is_empty() {
        return "unknown";
    }
    if text == gemini_error::RATE {
        return gemini_error::RATE;
    }
    if text == gemini_error::SPEND {
        return gemini_error::SPEND;
    }
    if text == gemini_error::UNKNOWN {
        return gemini_error::UNKNOWN;
    }
    if text.contains("api key not configured")
        || text.contains("oauth_not_logged_in")
        || text.contains("missing")
    {
        return "credential_missing";
    }
    if text.contains("oauth_session_expired")
        || text.contains("expired")
        || text.contains("token expired")
    {
        return "auth_expired";
    }
    if text.contains("401")
        || text.contains("unauthorized")
        || text.contains("invalid api key")
        || text.contains("invalid_api_key")
        || text.contains("authentication")
    {
        return "credential_invalid";
    }
    if text.contains("403") || text.contains("permission") || text.contains("forbidden") {
        return "permission_denied";
    }
    if text.contains("404")
        || text.contains("model_not_found")
        || text.contains("model not found")
        || text.contains("does not exist")
    {
        return "model_not_found";
    }
    if text.contains("429") || text.contains("rate limit") || text.contains("too many requests") {
        return "rate_limited";
    }
    if text.contains("quota")
        || text.contains("insufficient_quota")
        || text.contains("billing")
        || text.contains("balance")
    {
        return "quota_exhausted";
    }
    if text.contains("econnrefused")
        || text.contains("enotfound")
        || text.contains("econnreset")
        || text.contains("fetch failed")
        || text.contains("network")
        || text.contains("socket")
        || text.contains("dns")
        || text.contains("connect")
    {
        return "endpoint_unreachable";
    }
    if text.contains("timeout") || text.contains("etimedout") || text.contains("aborted") {
        return "timeout";
    }
    if text.contains("unsupported_wire")
        || text.contains("invalid json")
        || text.contains("unexpected token")
        || text.contains("protocol")
    {
        return "protocol_mismatch";
    }
    if text.contains("invalid_request_error")
        || text.contains("unsupported parameter")
        || HTTP_BAD_REQ_RE.is_match(&text)
    {
        return "request_incompatible";
    }
    "unknown"
}

fn connection_state_for_error_category(category: &str) -> &'static str {
    match category {
        "credential_missing"
        | "credential_invalid"
        | "auth_expired"
        | "quota_exhausted"
        | "gemini_spend_or_quota_exhausted"
        | "gemini_usage_limit_unknown"
        | "permission_denied"
        | "local_runtime_stopped" => "needs_attention",
        "model_not_found" | "capability_mismatch" | "request_incompatible" => "partial",
        _ => "unavailable",
    }
}

fn reason_for_error_category(category: &str) -> &'static str {
    match category {
        "credential_missing" => "缺少登录凭据",
        "credential_invalid" => "凭据无效",
        "auth_expired" => "登录已过期",
        "endpoint_unreachable" => "无法连接服务",
        "rate_limited" | "gemini_rate_limited" => "请求过于频繁",
        "gemini_spend_or_quota_exhausted" => "Gemini 支出上限或额度已用完",
        "gemini_usage_limit_unknown" => "Gemini 上游用量限制（原因未确认）",
        "quota_exhausted" => "额度已用完",
        "permission_denied" => "没有模型权限",
        "model_not_found" => "模型不存在",
        "protocol_mismatch" => "服务响应不兼容",
        "request_incompatible" => "请求参数或模型与当前接口协议不兼容",
        "local_runtime_stopped" => "本地服务未运行",
        "timeout" => "服务响应超时",
        _ => "连接失败",
    }
}

fn suggested_actions_for(category: Option<&str>, connection_state: &str) -> Vec<&'static str> {
    match category {
        Some("credential_missing") => vec!["添加凭据", "或选择授权登录"],
        Some("credential_invalid") => vec!["更新 API Key", "复制诊断信息"],
        Some("auth_expired") => vec!["重新登录"],
        Some("endpoint_unreachable") => vec!["重新测试", "检查 API 地址或网络"],
        Some("rate_limited" | "gemini_rate_limited") => vec!["稍后重试"],
        Some("gemini_spend_or_quota_exhausted" | "gemini_usage_limit_unknown") => {
            vec!["查看 AI Studio 支出", "查看 AI Studio 速率限制"]
        }
        Some("quota_exhausted") => vec!["查看服务商额度", "更换模型"],
        Some("permission_denied") => vec!["选择其他模型", "检查账号权限"],
        Some("model_not_found") => vec!["同步模型", "手动添加模型 ID"],
        Some("request_incompatible") => {
            vec!["请求参数或模型与当前接口协议不兼容，请检查所选模型或切换接口协议"]
        }
        Some("local_runtime_stopped") => vec!["启动本地服务", "重新检测"],
        Some("timeout") => vec!["重试", "检查网络"],
        _ => {
            if connection_state == "needs_attention" {
                vec!["立即修复"]
            } else {
                vec!["重新测试", "复制诊断信息"]
            }
        }
    }
}

fn provider_responded(error: &str, category: &str) -> bool {
    let text = error.to_ascii_lowercase();
    if HTTP_RESPONDED_RE.is_match(&text) {
        return true;
    }
    matches!(
        category,
        "request_incompatible"
            | "model_not_found"
            | "credential_invalid"
            | "permission_denied"
            | "rate_limited"
            | "quota_exhausted"
            | "gemini_rate_limited"
            | "gemini_spend_or_quota_exhausted"
            | "gemini_usage_limit_unknown"
    )
}

struct DiagnosticContext<'a> {
    connection_id: &'a str,
    config_version: Option<u64>,
    has_api_key: bool,
}

fn wrap_with_diagnostic(
    mut payload: Map<String, Value>,
    started_at: &str,
    connection_id: &str,
    config_version: Option<u64>,
) -> Value {
    let finished_at = now_iso();
    let error_category = payload
        .get("errorCategory")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let connection_state = payload
        .get("connectionState")
        .and_then(Value::as_str)
        .unwrap_or("unavailable")
        .to_owned();
    let sanitized_detail = payload
        .get("error")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(sanitize_diagnostic_detail);

    let mut diagnostic = Map::new();
    diagnostic.insert("connectionId".into(), json!(connection_id));
    if let Some(ver) = config_version {
        diagnostic.insert("configVersion".into(), json!(ver));
    }
    diagnostic.insert("startedAt".into(), json!(started_at));
    diagnostic.insert("finishedAt".into(), json!(finished_at));
    diagnostic.insert("trigger".into(), json!("user"));
    diagnostic.insert(
        "stages".into(),
        payload.get("stages").cloned().unwrap_or_else(|| json!([])),
    );
    if let Some(cat) = &error_category {
        diagnostic.insert("errorCategory".into(), json!(cat));
    }
    if let Some(detail) = sanitized_detail {
        diagnostic.insert("sanitizedDetail".into(), json!(detail));
    }
    diagnostic.insert(
        "suggestedActions".into(),
        json!(suggested_actions_for(
            error_category.as_deref(),
            &connection_state
        )),
    );
    payload.insert("diagnostic".into(), Value::Object(diagnostic));
    Value::Object(payload)
}

fn enrich_test_result(mut raw: Map<String, Value>, ctx: &DiagnosticContext<'_>) -> Value {
    let started_at = now_iso();
    if raw.get("success").and_then(Value::as_bool) == Some(true) {
        let latency = raw.get("latencyMs").and_then(Value::as_u64);
        raw.insert(
            "stages".into(),
            json!([
                stage("config", "passed", "配置完整", None),
                stage("connectivity", "passed", "服务可达", None),
                stage("auth", "passed", "凭据有效", None),
                stage("catalog", "skipped", "模型目录由同步流程单独验证", None),
                stage("min_inference", "passed", "最小请求成功", latency),
            ]),
        );
        raw.insert("connectionState".into(), json!("available"));
        raw.insert("connectionStateReason".into(), json!("连接测试成功"));
        return wrap_with_diagnostic(raw, &started_at, ctx.connection_id, ctx.config_version);
    }

    let err_text = raw
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or("连接失败")
        .to_owned();
    let error_category = classify_provider_error(&err_text);
    let connection_state = connection_state_for_error_category(error_category);
    let auth_failed = matches!(
        error_category,
        "credential_missing" | "credential_invalid" | "auth_expired" | "permission_denied"
    );
    let connectivity_failed = matches!(
        error_category,
        "endpoint_unreachable" | "timeout" | "local_runtime_stopped"
    );
    let server_reached = provider_responded(&err_text, error_category);
    let param_rejected = error_category == "request_incompatible";
    let latency = raw.get("latencyMs").and_then(Value::as_u64);
    let truncated: String = err_text.chars().take(200).collect();

    raw.insert("errorCategory".into(), json!(error_category));
    raw.insert("connectionState".into(), json!(connection_state));
    raw.insert(
        "connectionStateReason".into(),
        json!(reason_for_error_category(error_category)),
    );
    raw.insert(
        "stages".into(),
        json!([
            stage(
                "config",
                if !ctx.has_api_key && error_category == "credential_missing" {
                    "failed"
                } else {
                    "passed"
                },
                if !ctx.has_api_key {
                    "缺少凭据"
                } else {
                    "配置字段可提交"
                },
                None,
            ),
            stage(
                "connectivity",
                if connectivity_failed {
                    "failed"
                } else if server_reached || auth_failed {
                    "passed"
                } else {
                    "failed"
                },
                if connectivity_failed {
                    "无法连接服务"
                } else if server_reached {
                    "网络连通正常"
                } else {
                    "网络阶段未单独失败"
                },
                None,
            ),
            stage(
                "auth",
                if auth_failed {
                    "failed"
                } else if connectivity_failed {
                    "skipped"
                } else if param_rejected {
                    "passed"
                } else {
                    "failed"
                },
                if auth_failed {
                    "凭据或登录无效"
                } else if connectivity_failed {
                    "网络失败，未检查认证"
                } else if param_rejected {
                    "凭据已被服务接受"
                } else {
                    "请求被拒绝"
                },
                None,
            ),
            stage(
                "catalog",
                if error_category == "model_not_found" {
                    "failed"
                } else {
                    "skipped"
                },
                if error_category == "model_not_found" {
                    "模型不存在或不可用"
                } else {
                    "未单独检查模型目录"
                },
                None,
            ),
            stage("min_inference", "failed", &truncated, latency),
        ]),
    );
    wrap_with_diagnostic(raw, &started_at, ctx.connection_id, ctx.config_version)
}

fn resolve_subscription_test_result(
    oauth_status: Option<&Value>,
    model: &str,
    connection_id: &str,
    config_version: Option<u64>,
) -> Value {
    let started_at = now_iso();
    let status = oauth_status
        .and_then(|s| s["status"].as_str())
        .unwrap_or("disconnected");
    let mut payload = Map::new();
    if status == "connected" {
        payload.insert("success".into(), json!(true));
        payload.insert("model".into(), json!(model));
        payload.insert("latencyMs".into(), json!(0));
        payload.insert("connectionState".into(), json!("available"));
        payload.insert("connectionStateReason".into(), json!("授权登录有效"));
        payload.insert(
            "stages".into(),
            json!([
                stage("config", "passed", "配置完整", None),
                stage("connectivity", "passed", "授权通道可用", None),
                stage("auth", "passed", "登录有效", None),
                stage("catalog", "skipped", "订阅模型目录由内置清单提供", None),
                stage(
                    "min_inference",
                    "skipped",
                    "订阅登录不在此步发起计费推理",
                    None
                ),
            ]),
        );
        return wrap_with_diagnostic(payload, &started_at, connection_id, config_version);
    }

    let expired = status == "expired";
    payload.insert("success".into(), json!(false));
    payload.insert(
        "error".into(),
        json!(if expired {
            "oauth_session_expired"
        } else {
            "oauth_not_logged_in"
        }),
    );
    payload.insert(
        "errorCategory".into(),
        json!(if expired {
            "auth_expired"
        } else {
            "credential_missing"
        }),
    );
    payload.insert("connectionState".into(), json!("needs_attention"));
    payload.insert(
        "connectionStateReason".into(),
        json!(if expired {
            "登录已过期，请重新登录"
        } else {
            "尚未完成授权登录"
        }),
    );
    payload.insert(
        "stages".into(),
        json!([
            stage("config", "passed", "配置完整", None),
            stage(
                "connectivity",
                if expired { "passed" } else { "failed" },
                if expired { "服务可达" } else { "未登录" },
                None,
            ),
            stage(
                "auth",
                "failed",
                if expired {
                    "登录会话已过期"
                } else {
                    "尚未完成授权登录"
                },
                None,
            ),
            stage("catalog", "skipped", "认证失败，未检查模型目录", None),
            stage("min_inference", "skipped", "认证失败，未发起最小请求", None),
        ]),
    );
    wrap_with_diagnostic(payload, &started_at, connection_id, config_version)
}

fn uses_max_completion_tokens(model: &str) -> bool {
    let lower = model.trim().to_ascii_lowercase();
    let short = lower.rsplit('/').next().unwrap_or(&lower);
    short.starts_with("o1")
        || short.starts_with("o3")
        || short.starts_with("o4")
        || short.starts_with("gpt-5")
        || short.starts_with("gpt-6")
}

fn adapt_openai_chat_param_rejection(
    payload: &Value,
    status: u16,
    raw_error: &str,
) -> Option<Value> {
    if !matches!(status, 400 | 422) {
        return None;
    }
    let lower = raw_error.to_ascii_lowercase();
    let mut next = payload.as_object()?.clone();
    if next.contains_key("max_tokens")
        && (lower.contains("max_completion_tokens")
            || (lower.contains("max_tokens") && lower.contains("unsupported")))
    {
        let n = next
            .remove("max_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(1)
            .max(OPENAI_COMPLETION_TOKEN_PROBE);
        next.insert("max_completion_tokens".into(), json!(n));
        return Some(Value::Object(next));
    }
    if next.contains_key("max_completion_tokens")
        && lower.contains("max_completion_tokens")
        && (lower.contains("unsupported")
            || lower.contains("unknown")
            || lower.contains("unrecognized"))
    {
        let n = next
            .remove("max_completion_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(1);
        next.insert("max_tokens".into(), json!(n));
        return Some(Value::Object(next));
    }
    None
}

fn build_headers(map: &Map<String, Value>) -> Result<HeaderMap, String> {
    let mut headers = HeaderMap::new();
    for (k, v) in map {
        let Some(s) = v.as_str() else { continue };
        let name = HeaderName::from_bytes(k.as_bytes()).map_err(|_| "model_header_invalid")?;
        let mut val = HeaderValue::from_str(s).map_err(|_| "model_header_invalid")?;
        val.set_sensitive(true);
        headers.insert(name, val);
    }
    Ok(headers)
}

async fn post_json(
    network: &Network,
    url_str: &str,
    headers: &HeaderMap,
    body: &Value,
    cancel: &CancellationToken,
) -> Result<(u16, Url, String), String> {
    let url = Url::parse(url_str).map_err(|e| format!("invalid_url: {e}"))?;
    let is_loopback = matches!(
        url.host_str(),
        Some("127.0.0.1" | "localhost" | "[::1]" | "::1")
    );
    let mut builder = network
        .prepare(&url, cancel)
        .await
        .map_err(|e| e.0.to_owned())?
        .builder
        .connect_timeout(Duration::from_secs(5))
        .timeout(TEST_TIMEOUT);
    if is_loopback {
        builder = builder.no_proxy();
    }
    let client = builder.build().map_err(|e| format!("network_error: {e}"))?;
    let bytes = serde_json::to_vec(body).map_err(|e| e.to_string())?;
    let req = client
        .post(url.clone())
        .headers(headers.clone())
        .body(bytes);
    let send = async {
        let mut res = req.send().await.map_err(|e| {
            if e.is_timeout() {
                "timeout".to_owned()
            } else {
                format!("network error: {e}")
            }
        })?;
        let status = res.status().as_u16();
        let final_url = res.url().clone();
        let mut buf = Vec::new();
        while let Some(chunk) = res
            .chunk()
            .await
            .map_err(|e| format!("network error: {e}"))?
        {
            if buf.len() + chunk.len() > MAX_TEST_BODY_BYTES {
                let take = MAX_TEST_BODY_BYTES.saturating_sub(buf.len());
                buf.extend_from_slice(&chunk[..take]);
                break;
            }
            buf.extend_from_slice(&chunk);
        }
        Ok((
            status,
            final_url,
            String::from_utf8_lossy(&buf).into_owned(),
        ))
    };
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err("CANCELLED".to_owned()),
        res = tokio::time::timeout(TEST_TIMEOUT, send) => {
            res.unwrap_or_else(|_| Err("timeout".to_owned()))
        }
    }
}

pub async fn test_connection(
    home: &Path,
    id: &str,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    test_with_account(home, id, cancel, false).await
}

pub async fn test_with_account(
    home: &Path,
    id: &str,
    cancel: &CancellationToken,
    live: bool,
) -> Result<Value, String> {
    let normalized = read_normalized_items(home)?;
    let item = normalized
        .items
        .iter()
        .find(|entry| entry["id"].as_str() == Some(id))
        .cloned();
    let Some(item) = item else {
        let retired = normalized
            .models
            .iter()
            .find(|m| m["id"].as_str() == Some(id))
            .and_then(retired_model_config_code)
            .or_else(|| {
                normalized
                    .channels
                    .iter()
                    .find(|c| group_key(c) == id)
                    .and_then(retired_model_config_code)
            });
        let mut raw = Map::new();
        raw.insert("success".into(), json!(false));
        raw.insert(
            "error".into(),
            json!(retired.unwrap_or("Provider not found")),
        );
        return Ok(enrich_test_result(
            raw,
            &DiagnosticContext {
                connection_id: id,
                config_version: None,
                has_api_key: false,
            },
        ));
    };

    let config_version = item.get("configVersion").and_then(Value::as_u64);
    let auth_method = item
        .get("authMethod")
        .and_then(Value::as_str)
        .unwrap_or("api_key");
    let model = item.get("model").and_then(Value::as_str).unwrap_or("");
    let gid = group_key(&item);

    let result = if is_oauth_auth_method(auth_method) {
        let status = if live && auth_method == "oauth_chatgpt" {
            let s = crate::model_auth::status(home, &gid, cancel).await.ok();
            Some(json!({"status":crate::model_auth::subscription_state(s.as_ref())}))
        } else {
            derive_oauth_status(&item, now_ms())
        };
        resolve_subscription_test_result(status.as_ref(), model, id, config_version)
    } else {
        let inferred_channel = super::catalog_data::infer_channel_id(&item);
        let local_no_auth = super::catalog_data::is_local_no_auth_channel(
            &inferred_channel,
            item.get("baseUrl").and_then(Value::as_str),
        );
        let api_key = if local_no_auth
            && item.get("apiKeyConfigured").and_then(Value::as_bool) != Some(true)
        {
            String::new()
        } else {
            read_group_api_key(home, &gid, cancel)
                .await
                .ok()
                .flatten()
                .map(|s| s.expose().to_owned())
                .unwrap_or_default()
        };
        if api_key.is_empty() && !local_no_auth {
            let mut raw = Map::new();
            raw.insert("success".into(), json!(false));
            raw.insert("error".into(), json!("API key not configured"));
            enrich_test_result(
                raw,
                &DiagnosticContext {
                    connection_id: id,
                    config_version,
                    has_api_key: false,
                },
            )
        } else {
            let started = Instant::now();
            let secrets = connection_test_secrets(&api_key, item.get("customHeaders"));
            let outcome: Result<Map<String, Value>, String> = async {
                let resolved = resolve_channel_view(&item, &api_key)?;
                let headers = build_headers(&resolved.headers)?;
                let network = Network::new().map_err(|e| e.0.to_owned())?;
                match resolved.wire.as_str() {
                    "anthropic-messages" => {
                        let body = json!({
                            "model": model,
                            "messages": [{ "role": "user", "content": "hi" }],
                            "max_tokens": 1,
                        });
                        let (status, _, text) =
                            post_json(&network, &resolved.endpoint, &headers, &body, cancel)
                                .await?;
                        let latency = started.elapsed().as_millis() as u64;
                        if !(200..300).contains(&status) {
                            let safe: String = redact_test_credential(&text, &secrets)
                                .chars()
                                .take(200)
                                .collect();
                            return Ok(json!({
                                "success": false,
                                "error": format!("HTTP {status}: {safe}"),
                                "latencyMs": latency,
                            })
                            .as_object()
                            .cloned()
                            .unwrap());
                        }
                        let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                        let returned_model = parsed["model"].as_str().unwrap_or(model);
                        Ok(json!({
                            "success": true,
                            "model": returned_model,
                            "latencyMs": latency,
                        })
                        .as_object()
                        .cloned()
                        .unwrap())
                    }
                    "openai-responses" => {
                        let body = json!({
                            "model": model,
                            "input": [{ "role": "user", "content": [{ "type": "input_text", "text": "hi" }] }],
                            "max_output_tokens": OPENAI_COMPLETION_TOKEN_PROBE,
                            "store": false,
                        });
                        let (status, _, text) =
                            post_json(&network, &resolved.endpoint, &headers, &body, cancel)
                                .await?;
                        let latency = started.elapsed().as_millis() as u64;
                        if !(200..300).contains(&status) {
                            let safe: String = redact_test_credential(&text, &secrets)
                                .chars()
                                .take(200)
                                .collect();
                            return Ok(json!({
                                "success": false,
                                "error": format!("HTTP {status}: {safe}"),
                                "latencyMs": latency,
                            })
                            .as_object()
                            .cloned()
                            .unwrap());
                        }
                        let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                        let returned_model = parsed["model"].as_str().unwrap_or(model);
                        Ok(json!({
                            "success": true,
                            "model": returned_model,
                            "latencyMs": latency,
                        })
                        .as_object()
                        .cloned()
                        .unwrap())
                    }
                    "gemini" => {
                        let body = json!({
                            "contents": [{ "role": "user", "parts": [{ "text": "hi" }] }],
                        });
                        let (status, final_url, text) = post_json(
                            &network,
                            &resolved.test_endpoint,
                            &headers,
                            &body,
                            cancel,
                        )
                        .await?;
                        let latency = started.elapsed().as_millis() as u64;
                        if !(200..300).contains(&status) {
                            if status == 429
                                && final_url.origin().ascii_serialization()
                                    == "https://generativelanguage.googleapis.com"
                            {
                                let parsed: Value =
                                    serde_json::from_str(&text).unwrap_or(Value::Null);
                                let err_obj = parsed.get("error").unwrap_or(&parsed);
                                let (code, retry_after_ms) = gemini_error::classify(err_obj);
                                let mut obj = Map::new();
                                obj.insert("success".into(), json!(false));
                                obj.insert("error".into(), json!(code));
                                obj.insert("errorCategory".into(), json!(code));
                                obj.insert("latencyMs".into(), json!(latency));
                                if let Some(ms) = retry_after_ms {
                                    obj.insert("retryAfterMs".into(), json!(ms));
                                }
                                return Ok(obj);
                            }
                            let safe: String = redact_test_credential(&text, &secrets)
                                .chars()
                                .take(200)
                                .collect();
                            return Ok(json!({
                                "success": false,
                                "error": format!("HTTP {status}: {safe}"),
                                "latencyMs": latency,
                            })
                            .as_object()
                            .cloned()
                            .unwrap());
                        }
                        Ok(json!({
                            "success": true,
                            "model": model,
                            "latencyMs": latency,
                        })
                        .as_object()
                        .cloned()
                        .unwrap())
                    }
                    _ => {
                        let mut body = json!({
                            "model": model,
                            "messages": [{ "role": "user", "content": "hi" }],
                        });
                        if uses_max_completion_tokens(model) {
                            body["max_completion_tokens"] = json!(OPENAI_COMPLETION_TOKEN_PROBE);
                        } else {
                            body["max_tokens"] = json!(1);
                        }
                        let (mut status, _, mut text) =
                            post_json(&network, &resolved.endpoint, &headers, &body, cancel)
                                .await?;
                        if !(200..300).contains(&status)
                            && let Some(adapted) =
                                adapt_openai_chat_param_rejection(&body, status, &text)
                        {
                            let retry = post_json(
                                &network,
                                &resolved.endpoint,
                                &headers,
                                &adapted,
                                cancel,
                            )
                            .await?;
                            status = retry.0;
                            text = retry.2;
                        }
                        let latency = started.elapsed().as_millis() as u64;
                        if !(200..300).contains(&status) {
                            let safe: String = redact_test_credential(&text, &secrets)
                                .chars()
                                .take(200)
                                .collect();
                            return Ok(json!({
                                "success": false,
                                "error": format!("HTTP {status}: {safe}"),
                                "latencyMs": latency,
                            })
                            .as_object()
                            .cloned()
                            .unwrap());
                        }
                        let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                        let returned_model = parsed["model"].as_str().unwrap_or(model);
                        Ok(json!({
                            "success": true,
                            "model": returned_model,
                            "latencyMs": latency,
                        })
                        .as_object()
                        .cloned()
                        .unwrap())
                    }
                }
            }
            .await;

            let raw = match outcome {
                Ok(map) => map,
                Err(err) => {
                    let mut map = Map::new();
                    map.insert("success".into(), json!(false));
                    map.insert(
                        "error".into(),
                        json!(redact_test_credential(&err, &secrets)),
                    );
                    map.insert(
                        "latencyMs".into(),
                        json!(started.elapsed().as_millis() as u64),
                    );
                    map
                }
            };
            enrich_test_result(
                raw,
                &DiagnosticContext {
                    connection_id: id,
                    config_version,
                    has_api_key: true,
                },
            )
        }
    };

    // A connectivity result is not authority to mutate the directory.
    Ok(result)
}

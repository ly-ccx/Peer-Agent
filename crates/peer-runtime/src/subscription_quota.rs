//! Read-only OAuth subscription quota monitor (ChatGPT / Grok).
//!
//! Shares the native `ModelOAuth` credential store and pinned `Network` transport
//! (system proxy + trusted roots) without spawning any Node/Bun process.

use crate::{CancellationToken, model_config, model_oauth::ModelOAuth, usage_snapshot::transport};
use peer_protocol::{JsonLimits, decode_json_bounded};
use reqwest::Method;
use serde_json::{Value, json};
use std::path::Path;

const MAX_QUOTA_BODY_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionQuotaSnapshot {
    pub provider_id: String,
    pub auth_method: String,
    pub window: String,
    pub id: String,
    pub kind: String,
    pub available: bool,
    pub remaining_percent: u8,
    pub used_percent: u8,
    pub plan_label: Option<String>,
    pub resets_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<String>,
}

pub(crate) fn kind_for_window(id: &str) -> &'static str {
    let suffix = id.rsplit_once('_').map(|(_, suffix)| suffix).unwrap_or(id);
    match suffix {
        "5h" => "rolling_5h",
        "daily" => "daily",
        "weekly" => "weekly",
        "monthly" => "monthly",
        _ => "session",
    }
}

pub(crate) struct SubscriptionObservation {
    pub windows: Vec<SubscriptionQuotaSnapshot>,
    pub credits: Option<Value>,
}

pub(crate) struct ChatgptFacts {
    pub windows: Vec<SubscriptionQuotaSnapshot>,
    pub credits: Option<Value>,
}

fn clamp_percent(value: f64) -> Option<u8> {
    if !value.is_finite() {
        return None;
    }
    Some(value.round().clamp(0.0, 100.0) as u8)
}

fn env_override_active() -> bool {
    std::env::var_os("PEER_MODEL_API_KEY").is_some_and(|v| !v.is_empty())
}

fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v[key].as_str().map(str::trim).filter(|s| !s.is_empty())
}

struct QuotaTarget {
    auth_method: String,
    group_id: String,
    model_entry_id: String,
    account: Option<String>,
    channel_id: String,
}

fn find_quota_target(home: &Path, provider_id: &str) -> Option<QuotaTarget> {
    if env_override_active() || provider_id.trim().is_empty() {
        return None;
    }
    let file = home.join("llm-providers.json");
    if file.try_exists().ok() != Some(true) {
        return None;
    }
    let doc = model_config::read(&file).ok()?;
    let channel = doc["channels"].as_array()?.iter().find(|c| {
        c["id"].as_str() == Some(provider_id) || c["groupId"].as_str() == Some(provider_id)
    })?;
    let auth_method = text(channel, "authMethod")?;
    if !matches!(auth_method, "oauth_chatgpt" | "oauth_grok") || channel["oauthConfigured"] != true
    {
        return None;
    }
    let group_id = text(channel, "groupId")
        .or_else(|| text(channel, "id"))?
        .to_owned();
    let models = doc["models"].as_array()?;
    let matched_model = models
        .iter()
        .find(|m| {
            m["enabled"] != false
                && (m["groupId"].as_str() == Some(group_id.as_str())
                    || m["id"].as_str() == Some(provider_id))
        })
        .or_else(|| {
            models.iter().find(|m| {
                m["groupId"].as_str() == Some(group_id.as_str())
                    || m["id"].as_str() == Some(provider_id)
            })
        })?;
    let model_entry_id = text(matched_model, "id")?.to_owned();
    let channel_id = text(channel, "channelId")
        .map(str::to_owned)
        .unwrap_or_else(|| {
            if auth_method == "oauth_grok" {
                "grok".to_owned()
            } else {
                "openai".to_owned()
            }
        });
    Some(QuotaTarget {
        auth_method: auth_method.to_owned(),
        group_id,
        model_entry_id,
        account: text(channel, "oauthAccountId").map(str::to_owned),
        channel_id,
    })
}

/// Returns `true` when `provider_id` resolves to a configured OAuth subscription channel.
pub fn supports_subscription_quota(home: &Path, provider_id: &str) -> bool {
    find_quota_target(home, provider_id).is_some()
}

/// Fetches the current subscription quota snapshot for `provider_id`, returning `None` on
/// unsupported channels, missing credentials, network errors, or parse errors.
pub async fn fetch_subscription_quota(
    home: &Path,
    provider_id: &str,
    cancel: &CancellationToken,
) -> Option<SubscriptionQuotaSnapshot> {
    fetch_subscription_windows(home, provider_id, cancel)
        .await?
        .into_iter()
        .find(|window| window.available)
}

pub async fn fetch_subscription_windows(
    home: &Path,
    provider_id: &str,
    cancel: &CancellationToken,
) -> Option<Vec<SubscriptionQuotaSnapshot>> {
    fetch_windows(home, provider_id, cancel, None)
        .await
        .ok()
        .map(|observation| observation.windows)
}

pub(crate) async fn read_usage_windows(
    home: &Path,
    provider_id: &str,
    stamp: &str,
    cancel: &CancellationToken,
) -> Result<SubscriptionObservation, &'static str> {
    fetch_windows(home, provider_id, cancel, Some(stamp)).await
}

pub(crate) async fn fetch_observation(
    home: &Path,
    provider_id: &str,
    cancel: &CancellationToken,
) -> Result<SubscriptionObservation, &'static str> {
    fetch_windows(home, provider_id, cancel, None).await
}

async fn fetch_windows(
    home: &Path,
    provider_id: &str,
    cancel: &CancellationToken,
    stamp: Option<&str>,
) -> Result<SubscriptionObservation, &'static str> {
    let target = find_quota_target(home, provider_id).ok_or("subscription_unavailable")?;
    let config = model_config::read_binding(&home.join("llm-providers.json"))
        .map_err(|_| "account_state_unavailable")?;
    let binding = model_config::ModelBinding::new(
        home,
        &config,
        &json!({ "modelProviderId": target.model_entry_id }),
    )
    .map_err(|_| "account_changed")?;
    let cred_key = format!("model/{}/oauth-tokens", target.group_id);
    let access = if let Some(stamp) = stamp {
        let access = crate::model_oauth::read_usage_access(
            home,
            &cred_key,
            &target.auth_method,
            &binding,
            cancel,
        )
        .await?;
        if target
            .account
            .as_ref()
            .is_some_and(|id| access.account.as_ref() != Some(id))
            || !peer_store::usage_accounts::UsageAccounts::source_revision(home)
                .is_ok_and(|current| current == stamp)
        {
            return Err("account_changed");
        }
        access
    } else {
        let oauth = ModelOAuth::load(home, &cred_key, &target.auth_method, binding, cancel)
            .await
            .map_err(|_| "auth_expired")?;
        oauth.access(cancel).await.map_err(|_| "auth_expired")?
    };

    match target.auth_method.as_str() {
        "oauth_chatgpt" => {
            let mut headers = vec![
                ("Accept".to_owned(), "application/json".to_owned()),
                ("User-Agent".to_owned(), "PeerAgent/1.0".to_owned()),
                (
                    "Authorization".to_owned(),
                    format!("Bearer {}", access.secret.expose()),
                ),
            ];
            if let Some(account_id) = access.account.as_deref() {
                headers.push(("ChatGPT-Account-ID".to_owned(), account_id.to_owned()));
                headers.push(("chatgpt-account-id".to_owned(), account_id.to_owned()));
            }
            let bytes = transport::request(
                Method::GET,
                "https://chatgpt.com/backend-api/wham/usage",
                &headers,
                None,
                cancel,
            )
            .await?;
            let val = decode_bounded_json(&bytes).ok_or("invalid_vendor_response")?;
            let now = time::OffsetDateTime::now_utc().unix_timestamp();
            let mut facts = chatgpt_facts_from_payload(provider_id, &val, now)?;
            for window in &mut facts.windows {
                window.channel_id = Some(target.channel_id.clone());
            }
            Ok(SubscriptionObservation {
                windows: facts.windows,
                credits: facts.credits,
            })
        }
        "oauth_grok" => {
            let headers = vec![
                (
                    "Authorization".to_owned(),
                    format!("Bearer {}", access.secret.expose()),
                ),
                (
                    "Content-Type".to_owned(),
                    "application/grpc-web+proto".to_owned(),
                ),
                ("Accept".to_owned(), "application/grpc-web+proto".to_owned()),
                ("X-Grpc-Web".to_owned(), "1".to_owned()),
                ("X-User-Agent".to_owned(), "PeerAgent/1.0".to_owned()),
                ("Origin".to_owned(), "https://grok.com".to_owned()),
                (
                    "Referer".to_owned(),
                    "https://grok.com/?_s=usage".to_owned(),
                ),
                ("User-Agent".to_owned(), "PeerAgent/1.0".to_owned()),
            ];
            let bytes = transport::request(
                Method::POST,
                "https://grok.com/grok_api_v2.GrokBuildBilling/GetGrokCreditsConfig",
                &headers,
                Some(vec![0x00, 0x00, 0x00, 0x00, 0x00]),
                cancel,
            )
            .await?;
            parse_grok_grpc_web(provider_id, &bytes)
                .map(|mut window| {
                    window.channel_id = Some(target.channel_id.clone());
                    SubscriptionObservation {
                        windows: vec![window],
                        credits: None,
                    }
                })
                .ok_or("invalid_vendor_response")
        }
        _ => Err("subscription_unavailable"),
    }
}

pub(crate) fn decode_bounded_json(bytes: &[u8]) -> Option<Value> {
    decode_json_bounded(
        bytes,
        JsonLimits {
            bytes: MAX_QUOTA_BODY_BYTES,
            nodes: 8192,
            depth: 24,
            string_bytes: MAX_QUOTA_BODY_BYTES,
        },
    )
    .ok()
    .map(|d| d.value)
}

pub(crate) fn normalized_reset(value: &str) -> Option<String> {
    use time::{OffsetDateTime, format_description::well_known::Rfc3339};
    let date = OffsetDateTime::parse(value, &Rfc3339).ok().or_else(|| {
        let seconds = value.parse::<i64>().ok()?;
        let seconds = if seconds >= 100_000_000_000 {
            seconds / 1000
        } else {
            seconds
        };
        OffsetDateTime::from_unix_timestamp(seconds).ok()
    })?;
    date.format(&Rfc3339).ok()
}

fn extract_reset(v: &Value) -> Option<String> {
    if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
        return Some(s.to_owned());
    }
    v.as_f64()
        .filter(|n| n.is_finite() && *n > 0.0)
        .map(|n| n.floor().to_string())
}

fn positive_seconds(value: Option<&Value>) -> Option<i64> {
    value
        .and_then(|item| {
            item.as_i64().or_else(|| {
                item.as_f64()
                    .filter(|n| n.is_finite())
                    .map(|n| n.floor() as i64)
            })
        })
        .filter(|seconds| *seconds > 0)
}

fn limit_window_seconds(window: &Value) -> Option<i64> {
    positive_seconds(
        window
            .get("limit_window_seconds")
            .or_else(|| window.get("limitWindowSeconds")),
    )
}

fn window_name_from_limit(seconds: Option<i64>, fallback: &str) -> String {
    match seconds {
        Some(seconds) if seconds <= 6 * 3600 => "5h".to_owned(),
        Some(seconds) if seconds <= 48 * 3600 => "daily".to_owned(),
        Some(seconds) if seconds <= 10 * 24 * 3600 => "weekly".to_owned(),
        Some(_) => "monthly".to_owned(),
        None => fallback.to_owned(),
    }
}

fn percent_points(value: &Value) -> Option<u8> {
    let number = value
        .as_f64()
        .or_else(|| value.as_str()?.trim().parse::<f64>().ok())?;
    crate::quota_projection::clamp_percent(number).map(|number| number.round() as u8)
}

fn finish_window(mut window: SubscriptionQuotaSnapshot, id: String) -> SubscriptionQuotaSnapshot {
    window.kind = kind_for_window(&id).to_owned();
    window.id = id.clone();
    window.window = id;
    window.available = true;
    window
}

fn parse_reset_unix(value: &str) -> Option<i64> {
    use time::{OffsetDateTime, format_description::well_known::Rfc3339};
    if let Ok(date) = OffsetDateTime::parse(value, &Rfc3339) {
        return Some(date.unix_timestamp());
    }
    let seconds = value.parse::<i64>().ok()?;
    Some(if seconds >= 100_000_000_000 {
        seconds / 1000
    } else {
        seconds
    })
}

/// Keep a reset only when it belongs to this window. A 7-day absolute reset
/// copied onto a 5-hour window is dropped in favor of `reset_after_seconds`.
fn plausible_window_reset(window: &Value, limit: Option<i64>, now: i64) -> Option<String> {
    use time::{OffsetDateTime, format_description::well_known::Rfc3339};
    let raw = window
        .get("reset_at")
        .or_else(|| window.get("resetAt"))
        .and_then(extract_reset);
    let horizon = limit.map(|seconds| seconds.saturating_add(3600));
    let absolute = raw.as_deref().and_then(parse_reset_unix);
    let absolute_ok = match (absolute, horizon) {
        (Some(at), Some(max)) => at > now && at - now <= max,
        (Some(at), None) => at > now,
        _ => false,
    };
    if absolute_ok {
        return raw.as_deref().and_then(normalized_reset).or(raw);
    }
    let after = positive_seconds(
        window
            .get("reset_after_seconds")
            .or_else(|| window.get("resetAfterSeconds")),
    )?;
    if horizon.is_some_and(|max| after > max) {
        return None;
    }
    OffsetDateTime::from_unix_timestamp(now.saturating_add(after))
        .ok()?
        .format(&Rfc3339)
        .ok()
}

#[cfg(test)]
pub(crate) fn chatgpt_windows_from_payload(
    provider_id: &str,
    val: &Value,
    now: i64,
) -> Result<Vec<SubscriptionQuotaSnapshot>, &'static str> {
    Ok(chatgpt_facts_from_payload(provider_id, val, now)?.windows)
}

pub(crate) fn chatgpt_facts_from_payload(
    provider_id: &str,
    val: &Value,
    now: i64,
) -> Result<ChatgptFacts, &'static str> {
    let limits = val
        .get("rate_limit")
        .or_else(|| val.get("rateLimit"))
        .ok_or("invalid_vendor_response")?;
    let plan = val
        .get("plan_type")
        .or_else(|| val.get("planType"))
        .and_then(Value::as_str)
        .and_then(crate::quota_projection::plan_tier);
    let mut windows = Vec::new();
    append_limit_windows(&mut windows, limits, "", provider_id, &plan, now, true);
    if let Some(review) = val
        .get("code_review_rate_limit")
        .or_else(|| val.get("codeReviewRateLimit"))
        .filter(|value| value.is_object())
    {
        append_limit_windows(
            &mut windows,
            review,
            "code_review",
            provider_id,
            &plan,
            now,
            false,
        );
    }
    if let Some(rows) = val
        .get("additional_rate_limits")
        .or_else(|| val.get("additionalRateLimits"))
        .and_then(Value::as_array)
    {
        for row in rows {
            let limits = row
                .get("rate_limit")
                .or_else(|| row.get("rateLimit"))
                .filter(|value| value.is_object())
                .unwrap_or(row);
            let Some(prefix) = limit_slug(row) else {
                continue;
            };
            append_limit_windows(
                &mut windows,
                limits,
                &prefix,
                provider_id,
                &plan,
                now,
                false,
            );
        }
    }
    if windows.is_empty() {
        Err("invalid_vendor_response")
    } else {
        Ok(ChatgptFacts {
            windows,
            credits: chatgpt_credits(val),
        })
    }
}

fn append_limit_windows(
    windows: &mut Vec<SubscriptionQuotaSnapshot>,
    limits: &Value,
    prefix: &str,
    provider_id: &str,
    plan: &Option<String>,
    now: i64,
    keep_explicit_null_primary: bool,
) {
    for (snake, camel, fallback) in [
        ("primary_window", "primaryWindow", "5h"),
        ("secondary_window", "secondaryWindow", "weekly"),
    ] {
        let Some(window) = limits.get(snake).or_else(|| limits.get(camel)) else {
            continue;
        };
        if window.is_null() {
            let secondary = limits
                .get("secondary_window")
                .or_else(|| limits.get("secondaryWindow"));
            if keep_explicit_null_primary
                && snake == "primary_window"
                && secondary.is_some_and(|value| !value.is_null())
            {
                windows.push(chatgpt_unavailable(provider_id, "5h", plan.clone()));
            }
            continue;
        }
        let limit = limit_window_seconds(window);
        let base = window_name_from_limit(limit, fallback);
        let id = if prefix.is_empty() {
            base
        } else {
            format!("{prefix}_{base}")
        };
        if windows.iter().any(|item| item.id == id) {
            continue;
        }
        let payload = json!({
            "plan_type": plan.as_deref().map(|value| value.to_ascii_lowercase()),
            "rate_limit": { "primary_window": window }
        });
        if let Some(mut parsed) = parse_chatgpt_usage(provider_id, &payload) {
            parsed = finish_window(parsed, id);
            parsed.resets_at = plausible_window_reset(window, limit, now);
            if let Some(plan) = plan.clone() {
                parsed.plan_label = Some(plan);
            }
            windows.push(parsed);
        } else if prefix.is_empty() {
            windows.push(chatgpt_unavailable(provider_id, &id, plan.clone()));
        }
    }
}

fn limit_slug(row: &Value) -> Option<String> {
    let raw = [
        "metered_feature",
        "meteredFeature",
        "id",
        "limit_name",
        "limitName",
        "title",
    ]
    .iter()
    .find_map(|key| row.get(*key).and_then(Value::as_str))
    .unwrap_or("")
    .trim()
    .to_ascii_lowercase();
    let mut slug = String::new();
    let mut pending = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            if pending && !slug.is_empty() {
                slug.push('_');
            }
            pending = false;
            slug.push(ch);
        } else {
            pending = true;
        }
        if slug.len() >= 32 {
            break;
        }
    }
    (!slug.is_empty()).then_some(slug)
}

/// Credit balance is a ChatGPT usage-credit count, never a cash total.
pub(crate) fn chatgpt_credits(payload: &Value) -> Option<Value> {
    use serde_json::Map;
    let raw = payload.get("credits").filter(|value| value.is_object());
    let resets = payload
        .get("rate_limit_reset_credits")
        .or_else(|| payload.get("rateLimitResetCredits"))
        .filter(|value| value.is_object());
    if raw.is_none() && resets.is_none() {
        return None;
    }
    let mut fields = Map::new();
    let source = raw.unwrap_or(&Value::Null);
    fields.insert(
        "hasCredits".into(),
        json!(bool_field(source, &["has_credits", "hasCredits"]).unwrap_or(false)),
    );
    fields.insert(
        "unlimited".into(),
        json!(bool_field(source, &["unlimited"]).unwrap_or(false)),
    );
    if let Some(balance) = source.get("balance").and_then(plain_number) {
        fields.insert("balance".into(), json!(balance));
    }
    if let Some(messages) = source
        .get("approx_local_messages")
        .or_else(|| source.get("approxLocalMessages"))
        .and_then(plain_number)
    {
        fields.insert("approxLocalMessages".into(), json!(messages));
    }
    if let Some(resets) = resets {
        if let Some(count) = resets
            .get("available_count")
            .or_else(|| resets.get("availableCount"))
            .and_then(plain_number)
        {
            fields.insert("resetTokensRemaining".into(), json!(count));
        }
        if let Some(count) = resets
            .get("applicable_available_count")
            .or_else(|| resets.get("applicableAvailableCount"))
            .and_then(plain_number)
        {
            fields.insert("applicableResetTokens".into(), json!(count));
        }
        if let Some(expires) = resets
            .get("next_reset_token_expires_at")
            .or_else(|| resets.get("nextResetTokenExpiresAt"))
            .or_else(|| resets.get("expires_at"))
            .or_else(|| resets.get("expiresAt"))
            .and_then(extract_reset)
            .as_deref()
            .and_then(normalized_reset)
        {
            fields.insert("nextResetTokenExpiresAt".into(), json!(expires));
        }
    }
    Some(Value::Object(fields))
}

fn bool_field(value: &Value, keys: &[&str]) -> Option<bool> {
    keys.iter().find_map(|key| value.get(*key)?.as_bool())
}

fn plain_number(value: &Value) -> Option<f64> {
    let number = match value {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) => {
            let trimmed = text.trim().replace(',', "");
            if trimmed.is_empty()
                || !trimmed
                    .chars()
                    .all(|ch| ch.is_ascii_digit() || matches!(ch, '.' | '-' | '+'))
            {
                return None;
            }
            trimmed.parse().ok()?
        }
        _ => return None,
    };
    number.is_finite().then_some(number)
}

fn chatgpt_unavailable(
    provider_id: &str,
    id: &str,
    plan: Option<String>,
) -> SubscriptionQuotaSnapshot {
    SubscriptionQuotaSnapshot {
        provider_id: provider_id.to_owned(),
        auth_method: "oauth_chatgpt".to_owned(),
        window: id.to_owned(),
        id: id.to_owned(),
        kind: kind_for_window(id).to_owned(),
        available: false,
        remaining_percent: 0,
        used_percent: 0,
        plan_label: plan,
        resets_at: None,
        channel_id: Some("openai".to_owned()),
    }
}

pub(crate) fn parse_chatgpt_usage(
    provider_id: &str,
    payload: &Value,
) -> Option<SubscriptionQuotaSnapshot> {
    let rate_limit = payload
        .get("rate_limit")
        .or_else(|| payload.get("rateLimit"))?;
    let primary = rate_limit
        .get("primary_window")
        .or_else(|| rate_limit.get("primaryWindow"))
        .or_else(|| rate_limit.get("secondary_window"))
        .or_else(|| rate_limit.get("secondaryWindow"))?;
    let used = primary
        .get("used_percent")
        .or_else(|| primary.get("usedPercent"))
        .and_then(percent_points)?;
    let remaining = 100u8.saturating_sub(used);
    let plan_label = payload
        .get("plan_type")
        .or_else(|| payload.get("planType"))
        .and_then(Value::as_str)
        .and_then(crate::quota_projection::plan_tier);
    let resets_at = primary
        .get("reset_at")
        .or_else(|| primary.get("resetAt"))
        .and_then(extract_reset);
    Some(SubscriptionQuotaSnapshot {
        provider_id: provider_id.to_owned(),
        auth_method: "oauth_chatgpt".to_owned(),
        window: "primary_window".to_owned(),
        id: "primary_window".to_owned(),
        kind: kind_for_window("primary_window").to_owned(),
        available: true,
        remaining_percent: remaining,
        used_percent: used,
        plan_label,
        resets_at,
        channel_id: Some("openai".to_owned()),
    })
}

fn read_varint(bytes: &[u8], idx: &mut usize) -> Option<u64> {
    let mut result = 0u64;
    let mut shift = 0u32;
    while *idx < bytes.len() {
        let byte = bytes[*idx];
        *idx += 1;
        result |= u64::from(byte & 0x7f).checked_shl(shift)?;
        if byte & 0x80 == 0 {
            return Some(result);
        }
        shift += 7;
        if shift > 63 {
            return None;
        }
    }
    None
}

fn remember_timestamp(val: f64, timestamps: &mut Vec<i64>) {
    if val > 1_700_000_000.0 && val < 2_200_000_000.0 {
        timestamps.push(val.floor() as i64);
    }
}

fn collect_proto_numbers(
    bytes: &[u8],
    depth: usize,
    floats: &mut Vec<f64>,
    timestamps: &mut Vec<i64>,
    labels: &mut Vec<String>,
) {
    if depth > 6 {
        return;
    }
    let mut idx = 0usize;
    while idx < bytes.len() {
        let Some(key) = read_varint(bytes, &mut idx) else {
            break;
        };
        let wire_type = key & 0x07;
        match wire_type {
            0 => {
                let Some(val) = read_varint(bytes, &mut idx) else {
                    break;
                };
                remember_timestamp(val as f64, timestamps);
            }
            1 => {
                if idx + 8 > bytes.len() {
                    break;
                }
                let val = f64::from_le_bytes(bytes[idx..idx + 8].try_into().unwrap());
                idx += 8;
                if val.is_finite() {
                    if !(1_700_000_000.0..2_200_000_000.0).contains(&val) {
                        floats.push(val);
                    }
                    remember_timestamp(val, timestamps);
                }
            }
            2 => {
                let Some(len) = read_varint(bytes, &mut idx).and_then(|l| usize::try_from(l).ok())
                else {
                    break;
                };
                if idx.checked_add(len).is_none_or(|end| end > bytes.len()) {
                    break;
                }
                let nested = &bytes[idx..idx + len];
                idx += len;
                if let Some(label) = plan_label_text(nested) {
                    labels.push(label);
                } else {
                    collect_proto_numbers(nested, depth + 1, floats, timestamps, labels);
                }
            }
            5 => {
                if idx + 4 > bytes.len() {
                    break;
                }
                let val = f64::from(f32::from_le_bytes(bytes[idx..idx + 4].try_into().unwrap()));
                idx += 4;
                if val.is_finite() {
                    floats.push(val);
                }
            }
            _ => break,
        }
    }
}

fn plan_label_text(bytes: &[u8]) -> Option<String> {
    if !(2..=24).contains(&bytes.len()) {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    if !text
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == ' ' || c == '-' || c == '+')
    {
        return None;
    }
    let known = matches!(
        text.to_ascii_lowercase().as_str(),
        "pro"
            | "plus"
            | "max"
            | "ultra"
            | "lite"
            | "super"
            | "premium"
            | "basic"
            | "team"
            | "business"
            | "free"
    );
    known
        .then(|| crate::quota_projection::plan_tier(text))
        .flatten()
}

/// One protobuf frame is either a 0–100 percent or a 0–1 ratio.
/// A value above 1 selects the percent scale for the whole frame, so a
/// stray 1.0 or 0.64 cannot outrank a real 36.
fn grok_used_percent(floats: &[f64]) -> Option<f64> {
    let finite: Vec<f64> = floats
        .iter()
        .copied()
        .filter(|value| value.is_finite() && (0.0..=100.0).contains(value))
        .collect();
    if finite.is_empty() {
        return None;
    }
    let percent_scale = finite.iter().any(|value| *value > 1.0);
    let used = if percent_scale {
        finite.into_iter().fold(0.0_f64, f64::max)
    } else {
        finite
            .into_iter()
            .map(|value| value * 100.0)
            .fold(0.0_f64, f64::max)
    };
    Some(used.clamp(0.0, 100.0))
}

fn earliest_future_reset(timestamps: &[i64], now: i64) -> Option<String> {
    timestamps
        .iter()
        .copied()
        .filter(|at| *at > now)
        .min()
        .and_then(|at| normalized_reset(&at.to_string()))
}

pub(crate) fn parse_grok_grpc_web(
    provider_id: &str,
    bytes: &[u8],
) -> Option<SubscriptionQuotaSnapshot> {
    let mut frames = Vec::new();
    let mut i = 0usize;
    while i + 5 <= bytes.len() {
        let flags = bytes[i];
        let len =
            u32::from_be_bytes([bytes[i + 1], bytes[i + 2], bytes[i + 3], bytes[i + 4]]) as usize;
        i += 5;
        if i.checked_add(len).is_none_or(|end| end > bytes.len()) {
            break;
        }
        if (flags & 0x80) == 0 {
            frames.push(&bytes[i..i + len]);
        }
        i += len;
    }
    let payloads: Vec<&[u8]> = if frames.is_empty() {
        vec![bytes]
    } else {
        frames
    };
    let mut floats = Vec::new();
    let mut timestamps = Vec::new();
    let mut labels = Vec::new();
    for payload in payloads {
        collect_proto_numbers(payload, 0, &mut floats, &mut timestamps, &mut labels);
    }
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let used = match (
        grok_used_percent(&floats).and_then(clamp_percent),
        timestamps.is_empty(),
    ) {
        (Some(used), _) => used,
        (None, false) => 0,
        (None, true) => return None,
    };
    Some(SubscriptionQuotaSnapshot {
        provider_id: provider_id.to_owned(),
        auth_method: "oauth_grok".to_owned(),
        window: "weekly".to_owned(),
        id: "weekly".to_owned(),
        kind: "weekly".to_owned(),
        available: true,
        remaining_percent: 100u8.saturating_sub(used),
        used_percent: used,
        plan_label: labels.into_iter().next(),
        resets_at: earliest_future_reset(&timestamps, now),
        channel_id: Some("grok".to_owned()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_chatgpt_and_grok_subscription_quotas() {
        let chatgpt = json!({
            "plan_type": "plus",
            "rate_limit": {
                "primary_window": { "used_percent": 28, "reset_at": "2026-11-20T00:00:00Z" }
            }
        });
        let snap = parse_chatgpt_usage("p-gpt", &chatgpt).unwrap();
        assert_eq!(snap.remaining_percent, 72);
        assert_eq!(snap.used_percent, 28);
        assert_eq!(snap.plan_label.as_deref(), Some("Plus"));

        // gRPC-web frame carrying field #1 float 35.0
        let mut msg = vec![(1 << 3) | 5];
        msg.extend_from_slice(&35.0f32.to_le_bytes());
        let mut framed = vec![0u8];
        framed.extend_from_slice(&(msg.len() as u32).to_be_bytes());
        framed.extend_from_slice(&msg);
        let grok = parse_grok_grpc_web("p-grok", &framed).unwrap();
        assert_eq!(grok.remaining_percent, 65);
        assert_eq!(grok.used_percent, 35);
    }

    #[test]
    fn codex_windows_keep_their_own_resets() {
        use time::OffsetDateTime;
        let now = OffsetDateTime::now_utc().unix_timestamp();
        let soon = now + 2 * 3600 + 14 * 60;
        let weekish = now + 2 * 24 * 3600 + 20 * 3600;
        let payload = json!({
            "plan_type": "plus",
            "rate_limit": {
                "primary_window": {
                    "used_percent": 100,
                    "limit_window_seconds": 18000,
                    "reset_at": now + 7 * 24 * 3600,
                    "reset_after_seconds": 2 * 3600 + 14 * 60
                },
                "secondary_window": {
                    "used_percent": 62,
                    "limit_window_seconds": 604800,
                    "reset_at": weekish
                }
            }
        });
        let windows = chatgpt_windows_from_payload("codex", &payload, now).unwrap();
        assert_eq!(windows[0].window, "5h");
        assert_eq!(windows[0].remaining_percent, 0);
        let five = parse_reset_unix(windows[0].resets_at.as_deref().unwrap()).unwrap();
        assert!(
            (five - soon).abs() <= 2,
            "5h window must use its own short reset"
        );
        assert_eq!(windows[1].window, "weekly");
        let weekly = parse_reset_unix(windows[1].resets_at.as_deref().unwrap()).unwrap();
        assert!(weekly - now > 2 * 24 * 3600);

        let swapped = json!({
            "rate_limit": {
                "primary_window": {
                    "used_percent": 10,
                    "limit_window_seconds": 604800,
                    "reset_at": weekish
                }
            }
        });
        let named = chatgpt_windows_from_payload("codex", &swapped, now).unwrap();
        assert_eq!(named[0].window, "weekly");
    }

    #[test]
    fn supports_subscription_quota_only_for_configured_oauth_channels() {
        let root = tempfile::tempdir().unwrap();
        let cfg = json!({
            "version": 2,
            "channels": [
                { "id": "c-gpt", "groupId": "c-gpt", "authMethod": "oauth_chatgpt", "oauthConfigured": true },
                { "id": "c-api", "groupId": "c-api", "authMethod": "api_key", "apiKeyConfigured": true }
            ],
            "models": [
                { "id": "m-gpt", "groupId": "c-gpt", "model": "gpt-6.1-sol", "enabled": true },
                { "id": "m-api", "groupId": "c-api", "model": "deepseek", "enabled": true }
            ]
        });
        std::fs::write(
            root.path().join("llm-providers.json"),
            serde_json::to_string(&cfg).unwrap(),
        )
        .unwrap();
        assert!(supports_subscription_quota(root.path(), "c-gpt"));
        assert!(!supports_subscription_quota(root.path(), "c-api"));
        assert!(!supports_subscription_quota(root.path(), "missing"));
    }

    fn proto_varint(mut value: u64) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let mut byte = (value & 0x7f) as u8;
            value >>= 7;
            if value != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if value == 0 {
                break;
            }
        }
        out
    }

    fn grpc_frame(payload: &[u8]) -> Vec<u8> {
        let mut frame = vec![0];
        frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        frame.extend_from_slice(payload);
        frame
    }

    fn grok_frame(used: f64, reset_unix: u64, plan: Option<&str>) -> Vec<u8> {
        let mut payload = proto_varint((1 << 3) | 1);
        payload.extend_from_slice(&used.to_le_bytes());
        payload.extend(proto_varint(2 << 3));
        payload.extend(proto_varint(reset_unix));
        if let Some(plan) = plan {
            let bytes = plan.as_bytes();
            payload.extend(proto_varint((3 << 3) | 2));
            payload.extend(proto_varint(bytes.len() as u64));
            payload.extend_from_slice(bytes);
        }
        grpc_frame(&payload)
    }

    #[test]
    fn grok_weekly_window_accepts_percent_and_ratio_and_keeps_its_reset() {
        let reset = 1_900_000_000u64;
        let expected = normalized_reset(&reset.to_string()).unwrap();
        for used in [36.0, 0.36] {
            let grok =
                parse_grok_grpc_web("p-grok", &grok_frame(used, reset, Some("Pro"))).unwrap();
            assert_eq!(grok.window, "weekly");
            assert_eq!(grok.id, "weekly");
            assert_eq!(grok.kind, "weekly");
            assert_eq!(grok.remaining_percent, 64);
            assert_eq!(grok.used_percent, 36);
            assert_eq!(grok.resets_at.as_deref(), Some(expected.as_str()));
            assert_eq!(grok.plan_label.as_deref(), Some("Pro"));
            assert_ne!(grok.window, "credits");
            let encoded = serde_json::to_string(&grok).unwrap();
            assert!(!encoded.contains("credits"));
        }
        assert_eq!(grok_used_percent(&[36.0, 1.0]), Some(36.0));
        assert_eq!(grok_used_percent(&[0.36]), Some(36.0));
    }

    #[test]
    fn chatgpt_null_primary_stays_visible_and_string_percent_parses() {
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let payload = json!({
            "plan_type": "pro",
            "rate_limit": {
                "primary_window": null,
                "secondary_window": {
                    "used_percent": "28",
                    "limit_window_seconds": 604800,
                    "reset_at": now + 3 * 24 * 3600
                }
            }
        });
        let windows = chatgpt_windows_from_payload("codex", &payload, now).unwrap();
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].id, "5h");
        assert_eq!(windows[0].kind, "rolling_5h");
        assert!(!windows[0].available);
        assert_eq!(windows[0].plan_label.as_deref(), Some("Pro"));
        assert_eq!(windows[1].id, "weekly");
        assert_eq!(windows[1].kind, "weekly");
        assert!(windows[1].available);
        assert_eq!(windows[1].used_percent, 28);
        assert_eq!(windows[1].remaining_percent, 72);
        assert_eq!(windows[1].plan_label.as_deref(), Some("Pro"));
        assert!(windows[1].resets_at.is_some());
    }

    #[test]
    fn chatgpt_exhausted_weekly_keeps_the_credit_balance() {
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let payload = json!({
            "plan_type": "pro",
            "rate_limit": {
                "primary_window": {
                    "used_percent": 100,
                    "limit_window_seconds": 604800,
                    "reset_at": now + 3 * 24 * 3600
                },
                "secondary_window": null
            },
            "credits": {
                "has_credits": true,
                "unlimited": false,
                "balance": "4739",
                "approx_local_messages": 12
            },
            "rate_limit_reset_credits": {"available_count": 2},
            "code_review_rate_limit": {
                "primary_window": {
                    "used_percent": 10,
                    "limit_window_seconds": 604800,
                    "reset_at": now + 4 * 24 * 3600
                }
            }
        });
        let facts = chatgpt_facts_from_payload("codex", &payload, now).unwrap();
        assert_eq!(facts.windows[0].id, "weekly");
        assert_eq!(facts.windows[0].kind, "weekly");
        assert_eq!(facts.windows[0].remaining_percent, 0);
        assert_eq!(facts.windows[0].used_percent, 100);
        assert_eq!(facts.windows[0].plan_label.as_deref(), Some("Pro"));
        assert_eq!(facts.windows[1].id, "code_review_weekly");
        assert_eq!(facts.windows[1].kind, "weekly");
        let credits = facts.credits.unwrap();
        assert_eq!(credits["hasCredits"], true);
        assert_eq!(credits["unlimited"], false);
        assert_eq!(credits["balance"].as_f64(), Some(4739.0));
        assert_eq!(credits["approxLocalMessages"].as_f64(), Some(12.0));
        assert_eq!(credits["resetTokensRemaining"].as_f64(), Some(2.0));
        let mut card = crate::quota_projection::channel_card(
            "codex",
            "runtime",
            Some("Pro".to_owned()),
            "fresh",
            None,
            None,
            vec![json!({
                "id": "weekly",
                "kind": "weekly",
                "available": true,
                "usedPercent": 100,
                "remainingPercent": 0
            })],
            Vec::new(),
            Vec::new(),
        );
        crate::quota_projection::copy_credits(&mut card, &credits);
        assert_eq!(card["planTier"], "Pro");
        assert_eq!(card["windows"][0]["remainingPercent"], 0);
        assert_eq!(card["credits"]["balance"].as_f64(), Some(4739.0));
        assert!(card.get("balances").is_none());
        let decimal = chatgpt_credits(&json!({
            "credits": {"has_credits": true, "unlimited": false, "balance": "4739.00"}
        }))
        .unwrap();
        assert_eq!(decimal["balance"].as_f64(), Some(4739.0));
        let cash = chatgpt_credits(&json!({
            "credits": {"has_credits": true, "unlimited": false, "balance": "$4.20"}
        }))
        .unwrap();
        assert!(cash.get("balance").is_none());
    }
}

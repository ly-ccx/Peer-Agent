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

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionQuotaSnapshot {
    pub provider_id: String,
    pub auth_method: String,
    pub window: String,
    pub remaining_percent: u8,
    pub used_percent: u8,
    pub plan_label: Option<String>,
    pub resets_at: Option<String>,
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
    Some(QuotaTarget {
        auth_method: auth_method.to_owned(),
        group_id,
        model_entry_id,
        account: text(channel, "oauthAccountId").map(str::to_owned),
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
        .next()
}

pub async fn fetch_subscription_windows(
    home: &Path,
    provider_id: &str,
    cancel: &CancellationToken,
) -> Option<Vec<SubscriptionQuotaSnapshot>> {
    fetch_windows(home, provider_id, cancel, None).await.ok()
}

pub(crate) async fn read_usage_windows(
    home: &Path,
    provider_id: &str,
    stamp: &str,
    cancel: &CancellationToken,
) -> Result<Vec<SubscriptionQuotaSnapshot>, &'static str> {
    fetch_windows(home, provider_id, cancel, Some(stamp)).await
}

async fn fetch_windows(
    home: &Path,
    provider_id: &str,
    cancel: &CancellationToken,
    stamp: Option<&str>,
) -> Result<Vec<SubscriptionQuotaSnapshot>, &'static str> {
    let target = find_quota_target(home, provider_id).ok_or("subscription_unavailable")?;
    let config = model_config::read(&home.join("llm-providers.json"))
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
            let limits = val
                .get("rate_limit")
                .or_else(|| val.get("rateLimit"))
                .ok_or("invalid_vendor_response")?;
            let mut windows = Vec::new();
            for (snake, camel) in [
                ("primary_window", "primaryWindow"),
                ("secondary_window", "secondaryWindow"),
            ] {
                if let Some(window) = limits.get(snake).or_else(|| limits.get(camel)) {
                    let payload = json!({"plan_type":val.get("plan_type").or_else(||val.get("planType")),"rate_limit":{"primary_window":window}});
                    if let Some(mut parsed) = parse_chatgpt_usage(provider_id, &payload) {
                        parsed.window = snake.to_owned();
                        windows.push(parsed);
                    }
                }
            }
            (!windows.is_empty())
                .then_some(windows)
                .ok_or("invalid_vendor_response")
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
                .map(|w| vec![w])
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
        .and_then(Value::as_f64)
        .and_then(clamp_percent)?;
    let remaining = 100u8.saturating_sub(used);
    let plan_label = payload
        .get("plan_type")
        .or_else(|| payload.get("planType"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let resets_at = primary
        .get("reset_at")
        .or_else(|| primary.get("resetAt"))
        .and_then(extract_reset);
    Some(SubscriptionQuotaSnapshot {
        provider_id: provider_id.to_owned(),
        auth_method: "oauth_chatgpt".to_owned(),
        window: "primary_window".to_owned(),
        remaining_percent: remaining,
        used_percent: used,
        plan_label,
        resets_at,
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

fn collect_proto_numbers(
    bytes: &[u8],
    depth: usize,
    floats: &mut Vec<f64>,
    has_timestamp: &mut bool,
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
                if val > 1_700_000_000 && val < 2_200_000_000 {
                    *has_timestamp = true;
                }
            }
            1 => {
                if idx + 8 > bytes.len() {
                    break;
                }
                let val = f64::from_le_bytes(bytes[idx..idx + 8].try_into().unwrap());
                idx += 8;
                if val.is_finite() {
                    floats.push(val);
                    if val > 1_700_000_000.0 && val < 2_200_000_000.0 {
                        *has_timestamp = true;
                    }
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
                collect_proto_numbers(&bytes[idx..idx + len], depth + 1, floats, has_timestamp);
                idx += len;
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
    let mut has_timestamp = false;
    for payload in payloads {
        collect_proto_numbers(payload, 0, &mut floats, &mut has_timestamp);
    }
    let max_used = floats
        .into_iter()
        .filter(|v| v.is_finite() && (0.0..=100.0).contains(v))
        .fold(None::<f64>, |acc, v| Some(acc.map_or(v, |cur| cur.max(v))));
    let used = match (max_used.and_then(clamp_percent), has_timestamp) {
        (Some(u), _) => u,
        (None, true) => 0,
        (None, false) => return None,
    };
    Some(SubscriptionQuotaSnapshot {
        provider_id: provider_id.to_owned(),
        auth_method: "oauth_grok".to_owned(),
        window: "credits".to_owned(),
        remaining_percent: 100u8.saturating_sub(used),
        used_percent: used,
        plan_label: None,
        resets_at: None,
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
        assert_eq!(snap.plan_label.as_deref(), Some("plus"));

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
}

//! Optional read-only API-key observations. The channel's configured origin
//! must match the provider registry before the credential helper is consulted.
use super::transport;
use crate::{
    CancellationToken, credentials::HelperClient, subscription_quota::decode_bounded_json,
};
use peer_store::{ModelConfigStore, StoreError, usage_accounts::UsageAccounts};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

fn amount(v: &Value) -> Option<peer_protocol::Usd> {
    match v {
        Value::String(s) => peer_protocol::Usd::parse(s),
        Value::Number(n) => peer_protocol::Usd::from_number(n),
        _ => None,
    }
}
struct Endpoint {
    channel: &'static str,
    origin: &'static str,
    url: &'static str,
}
const GO_ORIGIN: &str = "https://opencode.ai";
const GO_USAGE: &str = "https://opencode.ai/zen/go/v1/usage";
const ENDPOINTS: &[Endpoint] = &[
    Endpoint {
        channel: "opencode-go",
        origin: GO_ORIGIN,
        url: GO_USAGE,
    },
    Endpoint {
        channel: "opencode-go-openai",
        origin: GO_ORIGIN,
        url: GO_USAGE,
    },
    Endpoint {
        channel: "opencode-go-anthropic",
        origin: GO_ORIGIN,
        url: GO_USAGE,
    },
    Endpoint {
        channel: "deepseek",
        origin: "https://api.deepseek.com",
        url: "https://api.deepseek.com/user/balance",
    },
    Endpoint {
        channel: "moonshot",
        origin: "https://api.moonshot.cn",
        url: "https://api.moonshot.cn/v1/users/me/balance",
    },
    Endpoint {
        channel: "moonshot",
        origin: "https://api.moonshot.ai",
        url: "https://api.moonshot.ai/v1/users/me/balance",
    },
    Endpoint {
        channel: "openrouter",
        origin: "https://openrouter.ai",
        url: "https://openrouter.ai/api/v1/credits",
    },
    Endpoint {
        channel: "kimi-coding-plan",
        origin: "https://api.kimi.com",
        url: "https://api.kimi.com/coding/v1/usages",
    },
    Endpoint {
        channel: "glm-coding-plan-cn",
        origin: "https://open.bigmodel.cn",
        url: "https://open.bigmodel.cn/api/monitor/usage/quota/limit",
    },
    Endpoint {
        channel: "glm-coding-plan-global",
        origin: "https://api.z.ai",
        url: "https://api.z.ai/api/monitor/usage/quota/limit",
    },
    Endpoint {
        channel: "minimax-cn",
        origin: "https://api.minimaxi.com",
        url: "https://api.minimaxi.com/v1/token_plan/remains",
    },
    Endpoint {
        channel: "minimax-global",
        origin: "https://api.minimax.io",
        url: "https://api.minimax.io/v1/token_plan/remains",
    },
    Endpoint {
        channel: "aliyun-bailian",
        origin: "https://coding.dashscope.aliyuncs.com",
        url: "https://bailian.console.aliyun.com/data/api.json?action=zeldaEasy.broadscope-bailian.codingPlan.queryCodingPlanInstanceInfoV2&product=broadscope-bailian&api=queryCodingPlanInstanceInfoV2&currentRegionId=cn-beijing",
    },
];
#[derive(Default)]
pub(super) struct RemoteFacts {
    pub windows: Vec<Value>,
    pub balances: Vec<Value>,
    pub spend: Vec<Value>,
}
fn reset_time(value: &Value) -> Option<String> {
    match value {
        Value::String(raw) => crate::subscription_quota::normalized_reset(raw),
        Value::Number(raw) => crate::subscription_quota::normalized_reset(&raw.to_string()),
        _ => None,
    }
}

fn window(id: String, unit: &str, used: u64, limit: u64, reset: Option<&str>) -> Value {
    json!({"id":id,"unit":unit,"used":used,"limit":limit,"remaining":limit.saturating_sub(used),
        "remainingPercent":(limit>0).then(||100.0*limit.saturating_sub(used) as f64/limit as f64),"reset":reset.and_then(|at|reset_time(&json!(at)))})
}
fn number(v: &Value) -> Option<u64> {
    v.as_u64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|v| *v <= 9_007_199_254_740_991)
}
fn parse(channel: &str, p: &Value) -> Option<RemoteFacts> {
    let mut f = RemoteFacts::default();
    match channel {
        "opencode-go" | "opencode-go-openai" | "opencode-go-anthropic" => {
            let now = time::OffsetDateTime::now_utc().unix_timestamp();
            for (field, id) in [
                ("rolling", "5h"),
                ("weekly", "weekly"),
                ("monthly", "monthly"),
            ] {
                let row = &p["usage"][field];
                let Some(used) = [
                    "usagePercent",
                    "usedPercent",
                    "percentUsed",
                    "percent",
                    "usage_percent",
                    "used_percent",
                    "utilization",
                    "utilizationPercent",
                    "utilization_percent",
                    "usage",
                ]
                .iter()
                .find_map(|key| {
                    row[*key]
                        .as_f64()
                        .or_else(|| row[*key].as_str()?.parse().ok())
                })
                .filter(|used| used.is_finite() && *used >= 0.0) else {
                    continue;
                };
                let reset = ["resetAt", "resetsAt", "reset_at", "resets_at"]
                    .iter()
                    .find_map(|key| reset_time(&row[*key]))
                    .or_else(|| {
                        let seconds = [
                            "resetInSec",
                            "resetInSeconds",
                            "resetSeconds",
                            "reset_in_sec",
                        ]
                        .iter()
                        .find_map(|key| number(&row[*key]))?;
                        reset_time(&json!(now.checked_add(i64::try_from(seconds).ok()?)?))
                    });
                f.windows
                    .push(json!({"id":id,"unit":"percent","usedPercent":used,
                    "remainingPercent":(100.0-used).max(0.0),"reset":reset}));
            }
        }
        "deepseek" => {
            let mut totals: BTreeMap<String, peer_protocol::Usd> = BTreeMap::new();
            for row in p["balance_infos"].as_array()? {
                let currency = row["currency"].as_str()?;
                if currency.len() != 3 || !currency.bytes().all(|b| b.is_ascii_uppercase()) {
                    return None;
                }
                let sum = totals
                    .entry(currency.into())
                    .or_insert(peer_protocol::Usd::ZERO);
                *sum = sum.checked_add(amount(&row["total_balance"])?)?;
            }
            f.balances = totals
                .into_iter()
                .map(|(currency, total)| json!({"currency":currency,"total":total}))
                .collect();
        }
        "moonshot" if p["code"] == 0 && p["status"] == true => {
            f.balances.push(
                json!({"currency":Value::Null,"total":amount(&p["data"]["available_balance"])?}),
            );
        }
        "openrouter" => {
            f.spend.push(json!({"currency":"USD","period":"total","amount":amount(&p["data"]["total_usage"])?}));
        }
        "kimi-coding-plan" => {
            for (i, row) in std::iter::once(&p["usage"])
                .chain(
                    p["limits"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|l| &l["detail"]),
                )
                .enumerate()
            {
                if let Some(limit) = number(&row["limit"])
                    && let Some(used) = number(&row["used"])
                        .or_else(|| limit.checked_sub(number(&row["remaining"])?))
                {
                    f.windows.push(window(
                        format!("kimi-{i}"),
                        "requests",
                        used,
                        limit,
                        row["resetTime"].as_str().or(row["resetAt"].as_str()),
                    ));
                }
            }
        }
        "glm-coding-plan-cn" | "glm-coding-plan-global"
            if p["code"] == 200 && p["success"] == true =>
        {
            for (i, row) in p["data"]["limits"].as_array()?.iter().enumerate() {
                let unit = match row["type"].as_str() {
                    Some("TOKENS_LIMIT") => "tokens",
                    Some("CREDIT_LIMIT") => "credits",
                    Some("TIME_LIMIT") => "requests",
                    _ => continue,
                };
                if let Some(pct) = row["percentage"].as_u64().filter(|v| *v <= 100) {
                    f.windows.push(json!({"id":format!("glm-{i}"),"unit":unit,"usedPercent":pct,"remainingPercent":100-pct}));
                }
            }
        }
        "minimax-cn" | "minimax-global" => {
            let data = p.get("data").unwrap_or(p);
            for base in [p, data] {
                if let Some(status) = base.get("base_resp")
                    && number(&status["status_code"]) != Some(0)
                {
                    return None;
                }
            }
            for (i, row) in data["model_remains"].as_array()?.iter().enumerate() {
                for period in ["interval", "weekly"] {
                    let total = number(&row[format!("current_{period}_total_count")]);
                    let left = number(&row[format!("current_{period}_usage_count")]);
                    if let (Some(total), Some(left)) = (total, left)
                        && total > 0
                        && left <= total
                    {
                        f.windows.push(window(
                            format!("minimax-{i}-{period}"),
                            "requests",
                            total - left,
                            total,
                            None,
                        ));
                    }
                }
            }
        }
        "aliyun-bailian" => {
            if p["success"] == false || p["status"] == false {
                return None;
            }
            // Nested instances need authoritative disambiguation. Only use the
            // response's explicitly selected quota.
            let data = p.get("data").unwrap_or(p);
            let quota = &data["codingPlanQuotaInfo"];
            for prefix in ["per5Hour", "perWeek", "perBillMonth"] {
                if let (Some(limit), Some(used)) = (
                    number(&quota[format!("{prefix}TotalQuota")]),
                    number(&quota[format!("{prefix}UsedQuota")]),
                ) {
                    f.windows.push(window(
                        prefix.into(),
                        "requests",
                        used,
                        limit,
                        quota[format!("{prefix}QuotaNextRefreshTime")].as_str(),
                    ));
                }
            }
        }
        _ => return None,
    }
    (!f.windows.is_empty() || !f.balances.is_empty() || !f.spend.is_empty()).then_some(f)
}
fn endpoint(row: &Value) -> Result<&'static Endpoint, &'static str> {
    if row["authMethod"] != "api_key" {
        return Err("endpoint_not_supported");
    }
    let raw = row["baseUrl"].as_str().ok_or("endpoint_not_supported")?;
    let origin = reqwest::Url::parse(raw).map_err(|_| "endpoint_not_supported")?;
    let userinfo = raw.split_once("://").is_some_and(|(_, address)| {
        address
            .split(['/', '?', '#', '\\'])
            .next()
            .is_some_and(|authority| authority.contains('@'))
    });
    if userinfo || !origin.username().is_empty() || origin.password().is_some() {
        return Err("endpoint_not_supported");
    }
    ENDPOINTS
        .iter()
        .find(|e| {
            row["channelId"] == e.channel && origin.origin().ascii_serialization() == e.origin
        })
        .ok_or("endpoint_not_supported")
}

fn channel(home: &Path, group: &str) -> Result<(&'static Endpoint, String), &'static str> {
    let config = ModelConfigStore::new(home)
        .read()
        .map_err(|_| "account_state_unavailable")?
        .value;
    let row = config["channels"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|v| v["id"] == group || v["groupId"] == group)
        .ok_or("channel_unavailable")?;
    let endpoint = endpoint(row)?;
    if row["apiKeyConfigured"] != true {
        return Err("auth_expired");
    }
    let group = row["groupId"]
        .as_str()
        .or(row["id"].as_str())
        .ok_or("channel_unavailable")?;
    if group.len() > 200
        || group.is_empty()
        || !group
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
    {
        return Err("invalid_channel");
    }
    Ok((endpoint, group.into()))
}

pub(super) async fn fetch(
    home: &Path,
    group: &str,
    stamp: &str,
    cancel: &CancellationToken,
) -> Result<RemoteFacts, &'static str> {
    let (endpoint, group) = channel(home, group)?;
    let helper = HelperClient::for_home(home).map_err(|_| "account_state_unavailable")?;
    // Confirm stable configuration at both sides of the helper read. Neither
    // the helper nor the official endpoint is awaited under a directory lock.
    check_binding(home, stamp).await?;
    let key = helper
        .get(&format!("model/{group}/api-key"), cancel)
        .await
        .map_err(super::credential_failure)?
        .ok_or("auth_expired")?;
    check_binding(home, stamp).await?;
    let (method, headers, body) = if endpoint.channel == "aliyun-bailian" {
        (reqwest::Method::POST,vec![("x-api-key".into(),key.expose().to_owned()),("X-DashScope-API-Key".into(),key.expose().to_owned()),("Content-Type".into(),"application/json".into())],
            Some(serde_json::to_vec(&json!({"queryCodingPlanInstanceInfoRequest":{"commodityCode":"sfm_codingplan_public_cn"}})).unwrap()))
    } else {
        (
            reqwest::Method::GET,
            vec![("Authorization".into(), format!("Bearer {}", key.expose()))],
            None,
        )
    };
    let bytes = transport::request(method, endpoint.url, &headers, body, cancel).await?;
    parse(
        endpoint.channel,
        &decode_bounded_json(&bytes).ok_or("invalid_vendor_response")?,
    )
    .ok_or("unsupported_vendor_observation")
}

async fn check_binding(home: &Path, stamp: &str) -> Result<(), &'static str> {
    let home = home.to_owned();
    let stamp = stamp.to_owned();
    tokio::task::spawn_blocking(move || {
        let guard = ModelConfigStore::new(&home)
            .begin(std::time::Duration::from_millis(250), None)
            .map_err(|error| {
                if matches!(error, StoreError::LockBusy) {
                    "lock_busy"
                } else {
                    "account_state_unavailable"
                }
            })?;
        if UsageAccounts::source_revision(&home).map_err(|_| "account_state_unavailable")? != stamp
        {
            return Err("account_changed");
        }
        guard.finish().map_err(|_| "account_changed")
    })
    .await
    .map_err(|_| "account_state_unavailable")?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn go_observations_have_distinct_windows_and_only_normalized_fields() {
        let payload = json!({"usage":{
            "rolling":{"usagePercent":16,"resetAt":"2026-12-06T13:07:00Z","account":"must not persist"},
            "weekly":{"used_percent":"63","resetsAt":1796568000000u64},
            "monthly":{"utilization":34,"resetInSec":120}
        }});
        for id in ["opencode-go", "opencode-go-openai", "opencode-go-anthropic"] {
            let facts = parse(id, &payload).unwrap();
            assert_eq!(facts.windows.len(), 3);
            assert_eq!(facts.windows[0]["id"], "5h");
            assert_eq!(facts.windows[1]["id"], "weekly");
            assert_eq!(facts.windows[2]["id"], "monthly");
            for (window, remaining) in facts.windows.iter().zip([84.0, 37.0, 66.0]) {
                assert_eq!(window["remainingPercent"], remaining);
                assert!(window["reset"].as_str().is_some());
                assert!(window.get("account").is_none());
            }
            assert!(facts.balances.is_empty());
            assert!(facts.spend.is_empty());
        }
        let partial = parse(
            "opencode-go",
            &json!({"usage":{
              "rolling":{"resetAt":"2026-12-06T13:07:00Z"},
              "weekly":{"usagePercent":0,"resetAt":"not a timestamp"}
            }}),
        )
        .unwrap();
        assert_eq!(partial.windows.len(), 1);
        assert_eq!(partial.windows[0]["remainingPercent"], 100.0);
        assert!(partial.windows[0]["reset"].is_null());
        assert!(parse("opencode-go", &json!({"usage":{}})).is_none());
    }

    #[test]
    fn go_registry_requires_the_fixed_origin_and_recognized_channel() {
        for id in ["opencode-go", "opencode-go-openai", "opencode-go-anthropic"] {
            let selected =
                |url: &str| endpoint(&json!({"authMethod":"api_key","channelId":id,"baseUrl":url}));
            assert_eq!(
                selected("https://opencode.ai/zen/go/v1").unwrap().url,
                GO_USAGE
            );
            for untrusted in [
                "http://opencode.ai",
                "https://opencode.ai:8443/",
                "https://opencode.ai.example.test",
                "https://name:secret@opencode.ai",
                "https://@opencode.ai",
                "https://opencode.ai@example.test",
            ] {
                assert!(selected(untrusted).is_err());
            }
        }
        assert!(endpoint(&json!({"authMethod":"api_key","channelId":"custom","baseUrl":"https://opencode.ai"})).is_err());
    }

    #[test]
    fn separate_currencies_and_zero_observation() {
        let obs=parse("deepseek",&json!({"balance_infos":[{"currency":"USD","total_balance":"0.10"},{"currency":"CNY","total_balance":"0"},{"currency":"USD","total_balance":"0.2"}]})).unwrap();
        assert_eq!(
            obs.balances,
            json!([{"currency":"CNY","total":"0"},{"currency":"USD","total":"0.3"}])
                .as_array()
                .unwrap()
                .clone()
        );
        assert!(parse("deepseek", &json!({"balance_infos":[]})).is_none());
    }
}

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
pub(crate) struct RemoteFacts {
    pub windows: Vec<Value>,
    pub balances: Vec<Value>,
    pub spend: Vec<Value>,
    pub plan_tier: Option<String>,
    pub channel_id: String,
}

pub(crate) fn supports_channel(channel_id: &str) -> bool {
    ENDPOINTS.iter().any(|e| e.channel == channel_id)
}
fn reset_time(value: &Value) -> Option<String> {
    match value {
        Value::String(raw) => crate::subscription_quota::normalized_reset(raw),
        Value::Number(raw) => crate::subscription_quota::normalized_reset(&raw.to_string()),
        _ => None,
    }
}

fn counted_window(
    id: &str,
    kind: &'static str,
    unit: &str,
    used: u64,
    limit: u64,
    reset: Option<String>,
    label: Option<String>,
) -> Value {
    let used_percent = (limit > 0).then(|| (100.0 * used as f64 / limit as f64).clamp(0.0, 100.0));
    crate::quota_projection::window_value(crate::quota_projection::WindowDraft {
        id: id.to_owned(),
        kind,
        label,
        used_percent,
        remaining_percent: None,
        resets_at: reset,
        available: true,
        unit: Some(unit.to_owned()),
        used: Some(used),
        limit: Some(limit),
        remaining: Some(limit.saturating_sub(used)),
    })
}

fn percent_window(
    id: &str,
    kind: &'static str,
    used_percent: Option<f64>,
    remaining_percent: Option<f64>,
    reset: Option<String>,
    label: Option<String>,
    unit: &str,
) -> Value {
    crate::quota_projection::window_value(crate::quota_projection::WindowDraft {
        id: id.to_owned(),
        kind,
        label,
        used_percent,
        remaining_percent,
        resets_at: reset,
        available: true,
        unit: Some(unit.to_owned()),
        used: None,
        limit: None,
        remaining: None,
    })
}

fn json_f64(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.trim().parse().ok())
        .filter(|number| number.is_finite())
}

fn field<'a>(row: &'a Value, name: &str) -> &'a Value {
    if let Some(value) = row.get(name)
        && !value.is_null()
    {
        return value;
    }
    let mut camel = String::new();
    let mut upper = false;
    for ch in name.chars() {
        if ch == '_' {
            upper = true;
            continue;
        }
        if upper {
            camel.push(ch.to_ascii_uppercase());
            upper = false;
        } else {
            camel.push(ch);
        }
    }
    row.get(&camel).unwrap_or(&Value::Null)
}

fn plausible_5h(kind: &str, reset: Option<String>, now_ms: i64) -> Option<String> {
    let reset = reset?;
    if kind != "rolling_5h" {
        return Some(reset);
    }
    let at = crate::subscription_quota::normalized_reset(&reset)
        .as_deref()
        .and_then(|text| {
            time::OffsetDateTime::parse(text, &time::format_description::well_known::Rfc3339).ok()
        })?
        .unix_timestamp()
        * 1000;
    let horizon = now_ms.saturating_add((5 * 3600 + 6 * 60) * 1000);
    (at > now_ms && at <= horizon).then_some(reset)
}
fn number(v: &Value) -> Option<u64> {
    v.as_u64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|v| *v <= 9_007_199_254_740_991)
}
fn parse(channel: &str, payload: &Value) -> Option<RemoteFacts> {
    let now_ms = time::OffsetDateTime::now_utc()
        .unix_timestamp()
        .saturating_mul(1000);
    parse_at(channel, payload, now_ms)
}

pub(super) fn parse_at(channel: &str, payload: &Value, now_ms: i64) -> Option<RemoteFacts> {
    let mut facts = RemoteFacts {
        channel_id: crate::quota_projection::canonical_channel(channel).to_owned(),
        ..RemoteFacts::default()
    };
    let now_seconds = now_ms / 1000;
    match channel {
        "opencode-go" | "opencode-go-openai" | "opencode-go-anthropic" => {
            facts.plan_tier = ["plan", "planType", "plan_type", "tier", "subscription"]
                .iter()
                .find_map(|key| {
                    payload[key]
                        .as_str()
                        .or_else(|| payload["usage"][key].as_str())
                })
                .and_then(crate::quota_projection::plan_tier);
            for (field_name, id, kind) in [
                ("rolling", "5h", "rolling_5h"),
                ("weekly", "weekly", "weekly"),
                ("monthly", "monthly", "monthly"),
            ] {
                let row = &payload["usage"][field_name];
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
                ]
                .iter()
                .find_map(|key| crate::quota_projection::percent_value(&row[key])) else {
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
                        reset_time(&json!(
                            now_seconds.checked_add(i64::try_from(seconds).ok()?)?
                        ))
                    });
                facts.windows.push(percent_window(
                    id,
                    kind,
                    Some(used),
                    None,
                    reset,
                    None,
                    "percent",
                ));
            }
        }
        "deepseek" => {
            let mut totals: BTreeMap<
                String,
                (
                    peer_protocol::Usd,
                    Option<peer_protocol::Usd>,
                    Option<peer_protocol::Usd>,
                ),
            > = BTreeMap::new();
            for row in payload["balance_infos"].as_array()? {
                let Some(currency) = row["currency"].as_str() else {
                    continue;
                };
                if currency.len() != 3 || !currency.bytes().all(|byte| byte.is_ascii_uppercase()) {
                    continue;
                }
                let Some(total) = amount(&row["total_balance"]) else {
                    continue;
                };
                let entry = totals.entry(currency.to_owned()).or_insert((
                    peer_protocol::Usd::ZERO,
                    None,
                    None,
                ));
                entry.0 = entry.0.checked_add(total)?;
                if let Some(paid) = amount(&row["topped_up_balance"]) {
                    entry.1 = Some(
                        entry
                            .1
                            .map_or(paid, |current| current.checked_add(paid).unwrap_or(current)),
                    );
                }
                if let Some(granted) = amount(&row["granted_balance"]) {
                    entry.2 = Some(entry.2.map_or(granted, |current| {
                        current.checked_add(granted).unwrap_or(current)
                    }));
                }
            }
            facts.balances = totals
                .into_iter()
                .map(|(currency, (total, paid, granted))| {
                    let mut balance = json!({"currency": currency, "total": total});
                    if let Some(paid) = paid {
                        balance["paid"] = json!(paid);
                    }
                    if let Some(granted) = granted {
                        balance["granted"] = json!(granted);
                    }
                    balance
                })
                .collect();
        }
        "moonshot" if payload["code"] == 0 && payload["status"] == true => {
            facts.balances.push(json!({
                "total": amount(&payload["data"]["available_balance"])?,
                "currencyMissing": true
            }));
        }
        "openrouter" => parse_openrouter(&mut facts, payload)?,
        "kimi-coding-plan" => parse_kimi(&mut facts, payload),
        "glm-coding-plan-cn" | "glm-coding-plan-global"
            if payload["code"] == 200 && payload["success"] == true =>
        {
            facts.plan_tier = payload["data"]["level"]
                .as_str()
                .and_then(crate::quota_projection::plan_tier);
            for row in payload["data"]["limits"].as_array()? {
                let Some((id, kind, unit)) = glm_identity(row) else {
                    continue;
                };
                let Some(used) = glm_used_percent(row) else {
                    continue;
                };
                let reset = plausible_5h(kind, reset_time(&row["nextResetTime"]), now_ms);
                facts.windows.push(percent_window(
                    &id,
                    kind,
                    Some(used),
                    None,
                    reset,
                    None,
                    unit,
                ));
            }
        }
        "minimax-cn" | "minimax-global" => parse_minimax(&mut facts, payload, now_ms)?,
        "aliyun-bailian" => parse_bailian(&mut facts, payload, now_ms)?,
        _ => return None,
    }
    (!facts.windows.is_empty() || !facts.balances.is_empty() || !facts.spend.is_empty())
        .then_some(facts)
}

fn parse_openrouter(facts: &mut RemoteFacts, payload: &Value) -> Option<()> {
    let credits = payload.get("credits").unwrap_or(payload);
    let key = payload.get("key");
    if let (Some(total_credits), Some(total_usage)) = (
        amount(&credits["data"]["total_credits"]).or_else(|| amount(&credits["total_credits"])),
        amount(&credits["data"]["total_usage"]).or_else(|| amount(&credits["total_usage"])),
    ) && let Some(remaining) = total_credits.checked_sub(total_usage)
    {
        facts
            .balances
            .push(json!({"currency": "USD", "total": remaining}));
        facts
            .spend
            .push(json!({"currency": "USD", "period": "total", "amount": total_usage}));
    }
    let key_body = key
        .and_then(|value| value.get("data").or(Some(value)))
        .unwrap_or(&Value::Null);
    if key_body.is_object() {
        let reset = key_body["limit_reset"].as_str().unwrap_or("");
        let (id, label) = match reset {
            "daily" => ("daily", "Key 日限额"),
            "weekly" => ("weekly", "Key 周限额"),
            "monthly" => ("monthly", "Key 月限额"),
            _ => ("key", "Key 限额"),
        };
        if let Some(limit_value) = json_f64(&key_body["limit"]).filter(|value| *value > 0.0) {
            let remaining_amount = json_f64(&key_body["limit_remaining"]);
            let consumed = json_f64(
                &key_body[match reset {
                    "daily" => "usage_daily",
                    "weekly" => "usage_weekly",
                    "monthly" => "usage_monthly",
                    _ => "usage",
                }],
            );
            let used_amount = remaining_amount
                .map(|remaining| (limit_value - remaining).max(0.0))
                .or(consumed);
            if let Some(used_amount) = used_amount {
                let used_percent = (used_amount / limit_value * 100.0).clamp(0.0, 100.0);
                facts.windows.push(percent_window(
                    id,
                    "key_limit",
                    Some(used_percent),
                    None,
                    None,
                    Some(label.into()),
                    "currency",
                ));
            }
        }
    }
    Some(())
}

fn push_kimi(
    facts: &mut RemoteFacts,
    row: &Value,
    id: &str,
    kind: &'static str,
    label: Option<String>,
) {
    let Some(limit) = number(&row["limit"]) else {
        return;
    };
    let Some(used) = number(&row["used"])
        .or_else(|| number(&row["remaining"]).and_then(|left| limit.checked_sub(left)))
    else {
        return;
    };
    let reset = ["resetTime", "resetAt", "reset_time", "reset_at"]
        .iter()
        .find_map(|key| reset_time(&row[key]));
    let window_id = if facts.windows.iter().any(|window| window["id"] == id) {
        format!("{id}-{}", facts.windows.len())
    } else {
        id.to_owned()
    };
    facts.windows.push(counted_window(
        &window_id, kind, "requests", used, limit, reset, label,
    ));
}

fn parse_kimi(facts: &mut RemoteFacts, payload: &Value) {
    push_kimi(
        facts,
        &payload["usage"],
        "plan",
        "session",
        Some("计划额度".into()),
    );
    for item in payload["limits"].as_array().into_iter().flatten() {
        let (id, kind, label) = kimi_identity(item);
        let detail = item.get("detail").unwrap_or(&Value::Null);
        push_kimi(facts, detail, &id, kind, label);
    }
}

fn kimi_identity(item: &Value) -> (String, &'static str, Option<String>) {
    let descriptor = item.get("window").filter(|value| value.is_object());
    let duration = descriptor.and_then(|window| number(&window["duration"]));
    match (
        descriptor.and_then(|window| window["timeUnit"].as_str()),
        duration,
    ) {
        (Some("TIME_UNIT_HOUR"), Some(5)) => ("5h".into(), "rolling_5h", Some("5 小时".into())),
        (Some("TIME_UNIT_HOUR"), Some(hours)) => (
            format!("hour-{hours}"),
            "rolling_5h",
            Some(format!("{hours} 小时")),
        ),
        (Some("TIME_UNIT_DAY"), Some(1)) => ("daily".into(), "daily", Some("1 天".into())),
        (Some("TIME_UNIT_DAY"), Some(7)) => ("weekly".into(), "weekly", Some("7 天".into())),
        (Some("TIME_UNIT_DAY"), Some(days)) => {
            (format!("day-{days}"), "daily", Some(format!("{days} 天")))
        }
        _ => ("extra".into(), "session", Some("附加窗口".into())),
    }
}

fn glm_identity(row: &Value) -> Option<(String, &'static str, &'static str)> {
    let row_type = row["type"].as_str()?;
    let unit = number(&row["unit"]);
    let count = number(&row["number"]);
    if row_type == "TIME_LIMIT" {
        let (id, kind) = match unit {
            Some(5) => ("mcp_monthly", "mcp"),
            Some(6) => ("mcp_weekly", "mcp"),
            Some(3) if count == Some(5) => ("mcp_5h", "mcp"),
            Some(1) => ("mcp_daily", "mcp"),
            _ => ("mcp", "mcp"),
        };
        return Some((id.to_owned(), kind, "requests"));
    }
    if !matches!(row_type, "TOKENS_LIMIT" | "CREDIT_LIMIT") {
        return None;
    }
    let (id, kind) = match (unit, count) {
        (Some(3), Some(5)) => ("5h", "rolling_5h"),
        (Some(6), _) => ("weekly", "weekly"),
        (Some(5), _) => ("monthly", "monthly"),
        (Some(1), _) => ("daily", "daily"),
        _ => ("plan", "session"),
    };
    let measure = if row_type == "CREDIT_LIMIT" {
        "credits"
    } else {
        "tokens"
    };
    let id = if row_type == "CREDIT_LIMIT" {
        format!("credit_{id}")
    } else {
        id.to_owned()
    };
    Some((id, kind, measure))
}

fn glm_used_percent(row: &Value) -> Option<f64> {
    let percentage = json_f64(&row["percentage"]).filter(|value| (0.0..=100.0).contains(value));
    let Some(limit) = number(&row["usage"]).filter(|limit| *limit > 0) else {
        return percentage;
    };
    let current = number(&row["currentValue"]);
    let remaining = number(&row["remaining"]);
    let used = match (remaining, current) {
        (Some(remaining), current) => limit.saturating_sub(remaining).max(current.unwrap_or(0)),
        (None, Some(current)) => current,
        (None, None) => return percentage,
    };
    Some((used as f64 / limit as f64 * 100.0).clamp(0.0, 100.0))
}

fn model_slug(name: &str) -> String {
    let mut slug = String::new();
    let mut gap = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            if gap && !slug.is_empty() {
                slug.push('_');
            }
            gap = false;
            slug.push(ch.to_ascii_lowercase());
            if slug.len() >= 32 {
                break;
            }
        } else {
            gap = true;
        }
    }
    if slug.is_empty() {
        "model".to_owned()
    } else {
        slug
    }
}

fn parse_minimax(facts: &mut RemoteFacts, payload: &Value, now_ms: i64) -> Option<()> {
    let data = payload.get("data").unwrap_or(payload);
    for row in [payload, data] {
        let status = field(row, "base_resp");
        if !status.is_null() && number(field(status, "status_code")).is_some_and(|code| code != 0) {
            return None;
        }
    }
    let models = field(data, "model_remains");
    let rows = models.as_array().map(Vec::as_slice).unwrap_or(&[]);
    let multiple = rows.len() > 1;
    for row in rows {
        let service = field(row, "model_name")
            .as_str()
            .unwrap_or("服务")
            .chars()
            .filter(|ch| !ch.is_control())
            .take(80)
            .collect::<String>();
        for weekly in [false, true] {
            let prefix = if weekly {
                "current_weekly"
            } else {
                "current_interval"
            };
            let total = number(field(row, &format!("{prefix}_total_count")));
            let remaining_count = number(field(row, &format!("{prefix}_usage_count")));
            let percent = json_f64(field(row, &format!("{prefix}_remaining_percent")))
                .filter(|value| (0.0..=100.0).contains(value));
            let status = number(field(row, &format!("{prefix}_status")));
            if status == Some(3)
                && weekly
                && matches!(
                    service.to_ascii_lowercase().as_str(),
                    "text generation" | "general"
                )
                && percent.is_some_and(|value| value >= 100.0)
            {
                continue;
            }
            if status == Some(3)
                && total.unwrap_or(0) == 0
                && remaining_count.unwrap_or(0) == 0
                && percent.is_some_and(|value| value >= 100.0)
            {
                continue;
            }
            let reset = epoch_reset(field(
                row,
                if weekly {
                    "weekly_end_time"
                } else {
                    "end_time"
                },
            ))
            .or_else(|| {
                let remains = number(field(
                    row,
                    if weekly {
                        "weekly_remains_time"
                    } else {
                        "remains_time"
                    },
                ))?;
                if remains == 0 {
                    return None;
                }
                reset_time(&json!(
                    now_ms.saturating_add(i64::try_from(remains).unwrap_or(0))
                ))
            });
            let (kind, label) = if weekly {
                ("weekly", format!("{service} · 周"))
            } else {
                ("rolling_5h", format!("{service} · 5h"))
            };
            let base = if weekly { "weekly" } else { "5h" };
            let mut id = if multiple {
                format!("{}_{base}", model_slug(&service))
            } else {
                base.to_owned()
            };
            if facts
                .windows
                .iter()
                .any(|window| window["id"].as_str() == Some(id.as_str()))
            {
                id = format!("{id}-{}", facts.windows.len());
            }
            if let Some(percent) = percent {
                facts.windows.push(percent_window(
                    &id,
                    kind,
                    None,
                    Some(percent),
                    reset,
                    Some(label),
                    "percent",
                ));
            } else if let (Some(total), Some(left)) = (total, remaining_count)
                && total > 0
                && left <= total
            {
                facts.windows.push(counted_window(
                    &id,
                    kind,
                    "requests",
                    total - left,
                    total,
                    reset,
                    Some(label),
                ));
            }
        }
    }
    if facts.windows.is_empty()
        && let Some(services) = data.get("services").and_then(Value::as_array)
    {
        for (index, row) in services.iter().enumerate() {
            let Some(used) = number(field(row, "usage")) else {
                continue;
            };
            let Some(limit) = number(field(row, "limit")).filter(|limit| *limit > 0) else {
                continue;
            };
            facts.windows.push(counted_window(
                &format!("service-{index}"),
                "model_pool",
                "requests",
                used,
                limit,
                None,
                Some(
                    field(row, "service_type")
                        .as_str()
                        .unwrap_or("服务")
                        .to_owned(),
                ),
            ));
        }
    }
    Some(())
}

fn epoch_reset(value: &Value) -> Option<String> {
    let raw = json_f64(value).filter(|value| *value > 0.0)?;
    let millis = if raw > 1e12 {
        raw
    } else if raw > 1e9 {
        raw * 1000.0
    } else {
        return None;
    };
    if millis > 8.64e15 {
        return None;
    }
    reset_time(&json!(millis.floor() as u64))
}

fn parse_bailian(facts: &mut RemoteFacts, payload: &Value, now_ms: i64) -> Option<()> {
    if payload["success"] == false || payload["status"] == false {
        return None;
    }
    let data = payload.get("data").unwrap_or(payload);
    let infos = data
        .get("codingPlanInstanceInfos")
        .or_else(|| data.get("coding_plan_instance_infos"))
        .and_then(Value::as_array);
    let quota = if let Some(infos) = infos {
        if infos.is_empty() {
            data.get("codingPlanQuotaInfo")
                .or_else(|| data.get("coding_plan_quota_info"))
        } else {
            let mut eligible: Vec<&Value> = infos
                .iter()
                .filter(|row| bailian_score(row, now_ms) >= 0)
                .collect();
            if eligible.is_empty() {
                return None;
            }
            eligible.sort_by_key(|row| std::cmp::Reverse(bailian_score(row, now_ms)));
            let active = (eligible.len() == 1
                || bailian_score(eligible[0], now_ms) > bailian_score(eligible[1], now_ms))
            .then_some(eligible[0]);
            active
                .and_then(|row| {
                    row.get("codingPlanQuotaInfo")
                        .or_else(|| row.get("coding_plan_quota_info"))
                })
                .or_else(|| {
                    data.get("codingPlanQuotaInfo")
                        .or_else(|| data.get("coding_plan_quota_info"))
                })
        }
    } else {
        data.get("codingPlanQuotaInfo")
            .or_else(|| data.get("coding_plan_quota_info"))
    }?;
    for (id, kind, prefixes) in [
        ("5h", "rolling_5h", ["per5Hour", "perFiveHour"].as_slice()),
        ("weekly", "weekly", ["perWeek"].as_slice()),
        (
            "monthly",
            "monthly",
            ["perBillMonth", "perMonth"].as_slice(),
        ),
    ] {
        let limit = prefixes
            .iter()
            .find_map(|prefix| number(&quota[format!("{prefix}TotalQuota")]));
        let used = prefixes
            .iter()
            .find_map(|prefix| number(&quota[format!("{prefix}UsedQuota")]));
        let Some((limit, used)) = limit.zip(used) else {
            continue;
        };
        let reset = prefixes
            .iter()
            .find_map(|prefix| reset_time(&quota[format!("{prefix}QuotaNextRefreshTime")]));
        facts.windows.push(counted_window(
            id, kind, "requests", used, limit, reset, None,
        ));
    }
    Some(())
}

fn bailian_score(row: &Value, now_ms: i64) -> i32 {
    let status = row
        .get("status")
        .or_else(|| row.get("instanceStatus"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_uppercase();
    if [
        "EXPIRED",
        "INVALID",
        "INACTIVE",
        "DISABLED",
        "TERMINATED",
        "STOPPED",
    ]
    .contains(&status.as_str())
        || row.get("isActive") == Some(&Value::Bool(false))
        || row.get("active") == Some(&Value::Bool(false))
    {
        return -1;
    }
    let expiry = ["endTime", "periodEndTime", "expireTime", "expirationTime"]
        .iter()
        .find_map(|key| reset_time(&row[*key]))
        .and_then(|text| {
            time::OffsetDateTime::parse(&text, &time::format_description::well_known::Rfc3339)
                .ok()
                .map(|time| time.unix_timestamp() * 1000)
        });
    if expiry.is_some_and(|at| at <= now_ms) {
        return -1;
    }
    if ["VALID", "ACTIVE"].contains(&status.as_str())
        || row.get("isActive") == Some(&Value::Bool(true))
        || row.get("active") == Some(&Value::Bool(true))
    {
        return 3;
    }
    if expiry.is_some() { 1 } else { 0 }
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

pub(crate) async fn fetch(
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
    let headers = if endpoint.channel == "aliyun-bailian" {
        vec![
            ("x-api-key".into(), key.expose().to_owned()),
            ("X-DashScope-API-Key".into(), key.expose().to_owned()),
            ("Content-Type".into(), "application/json".into()),
        ]
    } else {
        vec![("Authorization".into(), format!("Bearer {}", key.expose()))]
    };
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        load_vendor(endpoint, &headers, cancel),
    )
    .await
    .map_err(|_| "timeout")?
}

async fn load_vendor(
    endpoint: &'static Endpoint,
    headers: &[(String, String)],
    cancel: &CancellationToken,
) -> Result<RemoteFacts, &'static str> {
    if endpoint.channel == "openrouter" {
        return load_openrouter(endpoint, headers, cancel).await;
    }
    if matches!(endpoint.channel, "minimax-cn" | "minimax-global") {
        return load_minimax(endpoint, headers, cancel).await;
    }
    let body = (endpoint.channel == "aliyun-bailian").then(|| {
        serde_json::to_vec(&json!({
            "queryCodingPlanInstanceInfoRequest": {"commodityCode": "sfm_codingplan_public_cn"}
        }))
        .unwrap()
    });
    let method = if body.is_some() {
        reqwest::Method::POST
    } else {
        reqwest::Method::GET
    };
    let bytes = transport::request(method, endpoint.url, headers, body, cancel).await?;
    parse(
        endpoint.channel,
        &decode_bounded_json(&bytes).ok_or("invalid_vendor_response")?,
    )
    .ok_or("unsupported_vendor_observation")
}

async fn load_openrouter(
    endpoint: &'static Endpoint,
    headers: &[(String, String)],
    cancel: &CancellationToken,
) -> Result<RemoteFacts, &'static str> {
    let key_url = format!("{}/api/v1/key", endpoint.origin);
    let (credits, key) = tokio::join!(
        transport::request(reqwest::Method::GET, endpoint.url, headers, None, cancel),
        transport::request(reqwest::Method::GET, &key_url, headers, None, cancel),
    );
    let mut payload = serde_json::Map::new();
    let mut failure = None;
    match credits {
        Ok(bytes) => {
            payload.insert(
                "credits".into(),
                decode_bounded_json(&bytes).ok_or("invalid_vendor_response")?,
            );
        }
        Err(reason) => failure = Some(reason),
    }
    match key {
        Ok(bytes) => {
            payload.insert(
                "key".into(),
                decode_bounded_json(&bytes).ok_or("invalid_vendor_response")?,
            );
        }
        Err(reason) => failure = failure.or(Some(reason)),
    }
    parse(endpoint.channel, &Value::Object(payload))
        .ok_or(failure.unwrap_or("unsupported_vendor_observation"))
}

async fn load_minimax(
    endpoint: &'static Endpoint,
    headers: &[(String, String)],
    cancel: &CancellationToken,
) -> Result<RemoteFacts, &'static str> {
    let paths = [
        "/v1/token_plan/remains",
        "/v1/api/openplatform/coding_plan/remains",
    ];
    let mut failure = "unsupported_vendor_observation";
    for path in paths {
        let url = format!("{}{path}", endpoint.origin);
        match transport::request(reqwest::Method::GET, &url, headers, None, cancel).await {
            Ok(bytes) => {
                let payload = decode_bounded_json(&bytes).ok_or("invalid_vendor_response")?;
                if let Some(facts) = parse(endpoint.channel, &payload) {
                    return Ok(facts);
                }
            }
            Err(reason) if reason == "account_changed" || reason == "CANCELLED" => {
                return Err(reason);
            }
            Err(reason) => failure = reason,
        }
    }
    Err(failure)
}

async fn check_binding(home: &Path, stamp: &str) -> Result<(), &'static str> {
    let home = home.to_owned();
    let stamp = stamp.to_owned();
    tokio::task::spawn_blocking(move || {
        // Align with UsageAccounts::snapshot_channel and model_oauth::read_usage_access:
        // read-only quota probes never wait for or contend on the exclusive writer lock,
        // and fail closed as account_changed if either llm-providers.json or credentials.vault.json moves.
        if UsageAccounts::source_revision(&home).map_err(|_| "account_state_unavailable")? != stamp
        {
            return Err("account_changed");
        }
        ModelConfigStore::new(&home).read().map_err(|error| {
            if matches!(error, StoreError::VersionChanged) {
                "account_changed"
            } else {
                "account_state_unavailable"
            }
        })?;
        if UsageAccounts::source_revision(&home).map_err(|_| "account_state_unavailable")? != stamp
        {
            return Err("account_changed");
        }
        Ok(())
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

    #[test]
    fn absolute_usage_without_a_percent_is_not_a_percentage() {
        assert!(
            parse(
                "opencode-go",
                &json!({"usage":{"rolling":{"usage":16000,"resetAt":"2026-12-06T13:07:00Z"}}})
            )
            .is_none()
        );
        let facts = parse(
            "opencode-go",
            &json!({"plan":"pro","usage":{"weekly":{"usagePercent":110}}}),
        )
        .unwrap();
        assert_eq!(facts.channel_id, "opencode-go");
        assert_eq!(facts.plan_tier.as_deref(), Some("Pro"));
        assert_eq!(facts.windows[0]["usedPercent"], 100.0);
        assert_eq!(facts.windows[0]["remainingPercent"], 0.0);
        assert_eq!(facts.windows[0]["kind"], "weekly");
    }

    #[test]
    fn glm_windows_use_semantic_ids_float_percents_and_plan() {
        let now = 1_765_200_000_000i64;
        let payload = json!({
            "code": 200, "success": true,
            "data": {"level": "max", "limits": [
                {"type":"TOKENS_LIMIT","unit":3,"number":5,"percentage":0,"nextResetTime": now + 3_600_000},
                {"type":"TOKENS_LIMIT","unit":6,"number":1,"percentage":9,"nextResetTime": now + 86_400_000},
                {"type":"TIME_LIMIT","unit":5,"percentage":4,"nextResetTime": now + 86_400_000}
            ]}
        });
        let facts = parse_at("glm-coding-plan-cn", &payload, now).unwrap();
        assert_eq!(facts.channel_id, "glm-coding-plan-cn");
        assert_eq!(facts.plan_tier.as_deref(), Some("Max"));
        assert_eq!(facts.windows.len(), 3);
        assert_eq!(facts.windows[0]["id"], "5h");
        assert_eq!(facts.windows[0]["kind"], "rolling_5h");
        assert_eq!(facts.windows[0]["remainingPercent"], 100.0);
        assert_eq!(facts.windows[1]["id"], "weekly");
        assert_eq!(facts.windows[1]["kind"], "weekly");
        assert_eq!(facts.windows[1]["remainingPercent"], 91.0);
        assert_eq!(facts.windows[2]["id"], "mcp_monthly");
        assert_eq!(facts.windows[2]["kind"], "mcp");
        assert_eq!(facts.windows[2]["remainingPercent"], 96.0);
        for window in &facts.windows {
            assert!(window["resetsAt"].as_str().unwrap().contains('T'));
            assert!(!window["id"].as_str().unwrap().starts_with("glm-"));
        }
        let fraction = parse_at("glm-coding-plan-global", &json!({
            "code": 200, "success": true,
            "data": {"limits":[{"type":"TOKENS_LIMIT","unit":6,"number":1,"percentage":9.5,"nextResetTime": now + 86_400_000}]}
        }), now).unwrap();
        assert_eq!(fraction.windows.len(), 1);
        assert_eq!(fraction.windows[0]["usedPercent"], 9.5);
        assert_eq!(fraction.windows[0]["remainingPercent"], 90.5);
        assert_eq!(fraction.windows[0]["kind"], "weekly");
        let counted = parse_at(
            "glm-coding-plan-cn",
            &json!({
                "code": 200, "success": true,
                "data": {"limits":[{"type":"TOKENS_LIMIT","unit":3,"number":5,"usage":100,"remaining":64,"nextResetTime": now + 3_600_000}]}
            }),
            now,
        )
        .unwrap();
        assert_eq!(counted.windows.len(), 1);
        assert_eq!(counted.windows[0]["id"], "5h");
        assert_eq!(counted.windows[0]["usedPercent"], 36.0);
        assert_eq!(counted.windows[0]["remainingPercent"], 64.0);
    }

    #[test]
    fn minimax_remaining_percent_keeps_direction_and_reset() {
        let now = 1_765_200_000_000i64;
        let end = now + 3_600_000;
        let facts = parse_at(
            "minimax-cn",
            &json!({"data":{"model_remains":[{
                "model_name": "MiniMax-M2",
                "current_interval_remaining_percent": 40,
                "end_time": end
            }]}}),
            now,
        )
        .unwrap();
        assert_eq!(facts.windows[0]["id"], "5h");
        assert_eq!(facts.windows[0]["kind"], "rolling_5h");
        assert_eq!(facts.windows[0]["remainingPercent"], 40.0);
        assert_eq!(facts.windows[0]["usedPercent"], 60.0);
        assert!(facts.windows[0]["resetsAt"].as_str().is_some());
        assert!(
            !facts.windows[0]["id"]
                .as_str()
                .unwrap()
                .contains("interval")
        );
        let camel = parse_at(
            "minimax-global",
            &json!({"data":{"modelRemains":[{
                "modelName": "MiniMax-M2",
                "currentIntervalRemainingPercent": 40,
                "endTime": end
            }]}}),
            now,
        )
        .unwrap();
        assert_eq!(camel.windows[0]["remainingPercent"], 40.0);
        assert_eq!(camel.channel_id, "minimax-global");
        let multi = parse_at(
            "minimax-cn",
            &json!({"data":{"model_remains":[
                {"model_name":"MiniMax-M2","current_interval_remaining_percent":40,"end_time":end},
                {"model_name":"MiniMax-M2.5","current_interval_remaining_percent":10,"current_weekly_remaining_percent":20,"end_time":end,"weekly_end_time":end}
            ]}}),
            now,
        )
        .unwrap();
        let ids: Vec<_> = multi
            .windows
            .iter()
            .map(|window| window["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            ["minimax_m2_5h", "minimax_m2_5_5h", "minimax_m2_5_weekly"]
        );
        assert_eq!(
            ids.iter().collect::<std::collections::HashSet<_>>().len(),
            ids.len()
        );
    }

    #[test]
    fn kimi_bailian_openrouter_deepseek_and_moonshot_keep_their_facts() {
        let kimi = parse("kimi-coding-plan", &json!({
            "usage": {"limit": 100, "used": 10, "resetTime": "2026-12-10T00:00:00Z"},
            "limits": [{"window":{"timeUnit":"TIME_UNIT_HOUR","duration":5},"detail":{"limit":50,"used":5,"resetAt":"2026-12-09T02:00:00Z"}}]
        })).unwrap();
        assert_eq!(kimi.windows[0]["id"], "plan");
        assert_eq!(kimi.windows[0]["kind"], "session");
        assert_eq!(kimi.windows[1]["id"], "5h");
        assert_eq!(kimi.windows[1]["kind"], "rolling_5h");
        assert!(
            kimi.windows
                .iter()
                .all(|window| window["resetsAt"].as_str().is_some())
        );
        assert!(kimi.windows.iter().all(|window| window["id"] != "kimi-0"));

        let now = 1_765_200_000_000i64;
        let bailian = parse_at("aliyun-bailian", &json!({"success": true, "data": {"codingPlanInstanceInfos": [
            {"status":"EXPIRED","endTime":"2020-01-01T00:00:00Z","codingPlanQuotaInfo":{"per5HourTotalQuota":1,"per5HourUsedQuota":1}},
            {"status":"VALID","endTime":"2030-01-01T00:00:00Z","codingPlanQuotaInfo":{
                "per5HourTotalQuota":100,"per5HourUsedQuota":10,"per5HourQuotaNextRefreshTime": now + 3_600_000,
                "perWeekTotalQuota":200,"perWeekUsedQuota":20,"perWeekQuotaNextRefreshTime":1735689600000u64,
                "perBillMonthTotalQuota":300,"perBillMonthUsedQuota":30,"perBillMonthQuotaNextRefreshTime":"2030-02-01T00:00:00Z"
            }}
        ]}}), now).unwrap();
        assert_eq!(
            bailian
                .windows
                .iter()
                .map(|window| window["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["5h", "weekly", "monthly"]
        );
        assert_eq!(bailian.windows[0]["kind"], "rolling_5h");
        assert_eq!(bailian.windows[0]["remainingPercent"], 90.0);
        assert!(
            bailian
                .windows
                .iter()
                .all(|window| window["resetsAt"].as_str().is_some())
        );
        assert!(parse_at("aliyun-bailian", &json!({"success": true, "data": {"codingPlanInstanceInfos": [
            {"status":"EXPIRED","endTime":"2020-01-01T00:00:00Z","codingPlanQuotaInfo":{"per5HourTotalQuota":1,"per5HourUsedQuota":1}}
        ]}}), now).is_none());

        let router = parse(
            "openrouter",
            &json!({
                "credits": {"data": {"total_credits": "10.5", "total_usage": "2.4"}},
                "key": {"data": {"limit": 20, "limit_remaining": 15, "limit_reset": "weekly"}}
            }),
        )
        .unwrap();
        assert_eq!(router.balances[0]["currency"], "USD");
        assert_eq!(router.balances[0]["total"], "8.1");
        assert_eq!(router.windows[0]["id"], "weekly");
        assert_eq!(router.windows[0]["kind"], "key_limit");
        assert_eq!(router.windows[0]["usedPercent"], 25.0);
        assert_eq!(router.windows[0]["remainingPercent"], 75.0);
        assert_ne!(router.windows[0]["id"], "credits");
        let fractional_limit = parse(
            "openrouter",
            &json!({"key":{"data":{"limit":2.5,"limit_remaining":1.0,"limit_reset":"daily"}}}),
        )
        .unwrap();
        assert_eq!(fractional_limit.windows[0]["id"], "daily");
        assert_eq!(fractional_limit.windows[0]["kind"], "key_limit");
        assert_eq!(fractional_limit.windows[0]["usedPercent"], 60.0);
        assert_eq!(fractional_limit.windows[0]["remainingPercent"], 40.0);

        let deepseek = parse("deepseek", &json!({"balance_infos":[
            {"currency":"USD","total_balance":"1.00","topped_up_balance":"0.40","granted_balance":"0.60"},
            {"currency":"NO","total_balance":"nope"},
            {"currency":"CNY","total_balance":"2"}
        ]})).unwrap();
        assert_eq!(deepseek.balances[0]["currency"], "CNY");
        assert_eq!(deepseek.balances[0]["total"], "2");
        assert_eq!(deepseek.balances[1]["paid"], "0.4");
        assert_eq!(deepseek.balances[1]["granted"], "0.6");

        let moonshot = parse(
            "moonshot",
            &json!({"code":0,"status":true,"data":{"available_balance":"3.5"}}),
        )
        .unwrap();
        assert_eq!(moonshot.balances[0]["total"], "3.5");
        assert_eq!(moonshot.balances[0]["currencyMissing"], true);
        assert!(moonshot.balances[0].get("currency").is_none());
    }

    #[tokio::test]
    async fn check_binding_survives_concurrent_fan_out_under_writer_lock_and_fails_closed_on_mutation()
     {
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        let initial = json!({
            "version": 2,
            "models": [],
            "channels": [
                {"id":"deepseek","channelId":"deepseek","authMethod":"api_key","apiKeyConfigured":true,"baseUrl":"https://api.deepseek.com"},
                {"id":"glm","channelId":"glm-coding-plan-cn","authMethod":"api_key","apiKeyConfigured":true,"baseUrl":"https://open.bigmodel.cn/api/coding/paas/v4"},
                {"id":"go","channelId":"opencode-go","authMethod":"api_key","apiKeyConfigured":true,"baseUrl":"https://opencode.ai/zen/go/v1"}
            ]
        });
        std::fs::write(home.join("llm-providers.json"), initial.to_string()).unwrap();
        std::fs::write(
            home.join("credentials.vault.json"),
            r#"{"version":1,"records":{}}"#,
        )
        .unwrap();

        let stamp = UsageAccounts::source_revision(home).unwrap();
        // Hold the exclusive writer directory lock to prove read-only vendor probes do not fail with lock_busy.
        let tx = ModelConfigStore::new(home)
            .begin(std::time::Duration::from_secs(1), None)
            .unwrap();

        let (a, b, c, d) = tokio::time::timeout(std::time::Duration::from_millis(500), async {
            tokio::join!(
                check_binding(home, &stamp),
                check_binding(home, &stamp),
                check_binding(home, &stamp),
                check_binding(home, &stamp),
            )
        })
        .await
        .expect("lock-free check_binding must not wait for writer lock");
        for outcome in [a, b, c, d] {
            assert_eq!(outcome, Ok(()));
        }

        // Mutating llm-providers.json via the writer must immediately fail closed as account_changed.
        let mut updated = initial.clone();
        updated["channels"][0]["apiKeyConfigured"] = json!(false);
        let expected_rev = tx.snapshot().source_revision.clone();
        tx.commit(&expected_rev, &updated, None).unwrap();
        assert_eq!(check_binding(home, &stamp).await, Err("account_changed"));

        // Re-basing stamp succeeds, then mutating credentials.vault.json must also fail closed as account_changed.
        let next_stamp = UsageAccounts::source_revision(home).unwrap();
        assert_eq!(check_binding(home, &next_stamp).await, Ok(()));
        let tmp_vault = home.join("credentials.vault.json.tmp");
        std::fs::write(
            &tmp_vault,
            r#"{"version":1,"records":{"model/deepseek/api-key":{"nonce":"a","ciphertext":"b"}}}"#,
        )
        .unwrap();
        std::fs::rename(&tmp_vault, home.join("credentials.vault.json")).unwrap();
        assert_eq!(
            check_binding(home, &next_stamp).await,
            Err("account_changed")
        );
    }
}

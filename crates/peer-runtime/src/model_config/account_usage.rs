//! Unified per-provider account usage, subscription quota, vendor balance,
//! local request log aggregation, and channel monthly budget snapshot (`llm:quota`).
use super::crud::{list_providers, now_iso, now_ms};
use crate::{
    CancellationToken,
    subscription_quota::{self, SubscriptionQuotaSnapshot},
    usage_snapshot::vendor,
};
use peer_store::{channel_budget::channel_budget, usage_accounts::UsageAccounts};
use serde_json::{Map, Value, json};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader},
    path::Path,
    sync::{LazyLock, Mutex},
};

const QUOTA_TTL_MS: u64 = 60_000;
const LOCAL_USAGE_MAX_LINES: usize = 5000;
const LOCAL_USAGE_TAIL_BYTES: u64 = 8 * 1024 * 1024;

struct CacheEntry {
    expires_at: u64,
    result: Value,
}

static QUOTA_CACHE: LazyLock<Mutex<HashMap<String, CacheEntry>>> = LazyLock::new(Default::default);
static LAST_SUCCESS: LazyLock<Mutex<HashMap<String, Value>>> = LazyLock::new(Default::default);

pub fn clear_account_usage_cache() {
    if let Ok(mut g) = QUOTA_CACHE.lock() {
        g.clear();
    }
    if let Ok(mut g) = LAST_SUCCESS.lock() {
        g.clear();
    }
}

fn account_usage_identity(provider: Option<&Value>) -> String {
    let Some(p) = provider else {
        return "null".to_owned();
    };
    json!([
        p.get("id"),
        p.get("groupId"),
        p.get("channelId"),
        p.get("authMethod"),
        p.get("baseUrl"),
        p.get("accountUsageRevision"),
        p.get("oauthStatus"),
    ])
    .to_string()
}

fn unavailable_account_usage(channel_id: Option<&str>) -> Value {
    let (reason, required_auth): (&str, Option<&str>) = match channel_id.unwrap_or("") {
        "openai" => (
            "API 平台组织用量需要独立 Admin Key；ChatGPT OAuth 查询的是订阅额度",
            Some("admin_key"),
        ),
        "anthropic" => (
            "组织用量需要独立 Admin Key；Claude 订阅需要独立登录态",
            Some("admin_key"),
        ),
        "google-ai" => ("Gemini API Key 渠道提供 Peer Agent 本地用量统计", None),
        "volcengine-ark" => (
            "计划用量需要额外 arkcli 登录；不会发送收费推理请求探测限流",
            Some("cli_login"),
        ),
        "xiaomi-mimo" => ("账户余额需要 MiMo 控制台会话", Some("web_session")),
        "xiaomi-mimo-token-plan" => (
            "Token Plan 账户数据需要 MiMo 控制台会话",
            Some("web_session"),
        ),
        "aliyun-bailian" => (
            "API Key 额度查询为 best-effort；控制台会话路径不在本阶段范围",
            Some("web_session"),
        ),
        "minimax-cn" | "minimax-global" => (
            "计划额度需要本区域 Token/Coding Plan Key；普通推理 Key 不保证支持",
            Some("coding_plan_key"),
        ),
        "moonshot" => ("余额查询需要当前渠道的 API Key", None),
        "openrouter" => ("余额与 Key 消费查询需要当前渠道的 API Key", None),
        "openai-compatible" | "anthropic-compatible" => (
            "自定义服务没有统一账户接口；仅提供 Peer Agent 本地统计",
            None,
        ),
        _ => ("当前渠道与认证组合尚无已接通的数据源", None),
    };
    let unavailable: Vec<Value> = ["balance", "windows", "spend"]
        .iter()
        .map(|dim| {
            let mut m = Map::new();
            m.insert("dimension".into(), json!(dim));
            m.insert("reason".into(), json!(reason));
            if let Some(auth) = required_auth {
                m.insert("requiredAuth".into(), json!(auth));
            }
            Value::Object(m)
        })
        .collect();
    json!({
        "success": false,
        "status": "unsupported",
        "unavailable": unavailable,
    })
}

fn legacy_channel_for_auth(auth_method: &str) -> Option<&'static str> {
    match auth_method {
        "oauth_chatgpt" => Some("openai"),
        "oauth_grok" => Some("grok"),
        _ => None,
    }
}

fn subscription_window_json(w: &SubscriptionQuotaSnapshot) -> Value {
    let mut obj = Map::new();
    obj.insert("id".into(), json!(w.id));
    obj.insert("kind".into(), json!(w.kind));
    obj.insert("label".into(), json!(w.window));
    obj.insert("available".into(), json!(w.available));
    if w.available {
        obj.insert("remainingPercent".into(), json!(w.remaining_percent));
        obj.insert("usedPercent".into(), json!(w.used_percent));
    }
    if let Some(ref reset) = w.resets_at {
        obj.insert("resetsAt".into(), json!(reset));
    }
    Value::Object(obj)
}

fn format_subscription_observation(
    auth_method: &str,
    obs: &subscription_quota::SubscriptionObservation,
) -> Value {
    let primary = obs
        .windows
        .iter()
        .find(|w| w.available)
        .or_else(|| obs.windows.first());
    let windows: Vec<Value> = obs.windows.iter().map(subscription_window_json).collect();
    let mut obj = Map::new();
    obj.insert("success".into(), json!(true));
    obj.insert("status".into(), json!("ok"));
    obj.insert(
        "provider".into(),
        json!(if auth_method == "oauth_grok" {
            "grok"
        } else {
            "chatgpt"
        }),
    );
    if let Some(p) = primary {
        if let Some(ref plan) = p.plan_label {
            obj.insert("planLabel".into(), json!(plan));
        }
        if p.available {
            obj.insert("remainingPercent".into(), json!(p.remaining_percent));
            obj.insert("usedPercent".into(), json!(p.used_percent));
        }
        if let Some(ref reset) = p.resets_at {
            obj.insert("resetsAt".into(), json!(reset));
        }
    }
    if let Some(ref credits) = obs.credits {
        obj.insert("credits".into(), credits.clone());
    }
    obj.insert("windows".into(), Value::Array(windows));
    obj.insert("fetchedAt".into(), json!(now_iso()));
    Value::Object(obj)
}

fn format_vendor_observation(facts: &vendor::RemoteFacts) -> Value {
    let mut obj = Map::new();
    obj.insert("success".into(), json!(true));
    obj.insert("status".into(), json!("ok"));
    if let Some(ref plan) = facts.plan_tier {
        obj.insert("planLabel".into(), json!(plan));
    }
    if !facts.windows.is_empty() {
        obj.insert("windows".into(), Value::Array(facts.windows.clone()));
    }
    if !facts.balances.is_empty() {
        obj.insert("balances".into(), Value::Array(facts.balances.clone()));
    }
    if !facts.spend.is_empty() {
        obj.insert("spend".into(), Value::Array(facts.spend.clone()));
    }
    obj.insert("fetchedAt".into(), json!(now_iso()));
    Value::Object(obj)
}

fn read_recent_usage_rows(home: &Path) -> Result<Vec<Value>, std::io::Error> {
    let path = home.join("usage").join("requests.jsonl");
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let mut file = std::fs::File::open(&path)?;
    let len = file.metadata()?.len();
    let skip_first = if len > LOCAL_USAGE_TAIL_BYTES {
        use std::io::{Seek, SeekFrom};
        file.seek(SeekFrom::Start(len - LOCAL_USAGE_TAIL_BYTES))?;
        true
    } else {
        false
    };
    let reader = BufReader::new(file);
    let mut ring: std::collections::VecDeque<String> =
        std::collections::VecDeque::with_capacity(LOCAL_USAGE_MAX_LINES);
    for (idx, line) in reader.lines().enumerate() {
        let line = line?;
        if skip_first && idx == 0 {
            continue;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if ring.len() == LOCAL_USAGE_MAX_LINES {
            ring.pop_front();
        }
        ring.push_back(trimmed.to_owned());
    }
    let mut rows = Vec::with_capacity(ring.len());
    for line in ring {
        if let Ok(val) = serde_json::from_str::<Value>(&line)
            && val.is_object()
        {
            rows.push(val);
        }
    }
    Ok(rows)
}

fn aggregate_local_usage(provider: &Value, providers: &[Value], rows: &[Value]) -> Value {
    let group = provider
        .get("groupId")
        .or_else(|| provider.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let index: HashMap<&str, &str> = providers
        .iter()
        .filter_map(|p| {
            let id = p.get("id").and_then(Value::as_str)?;
            let g = p.get("groupId").and_then(Value::as_str).unwrap_or(id);
            Some((id, g))
        })
        .collect();

    let count_u64 = |v: Option<&Value>| -> u64 {
        match v {
            Some(Value::Number(n)) => n
                .as_u64()
                .or_else(|| {
                    let f = n.as_f64()?;
                    (f.is_finite() && f >= 0.0).then_some(f as u64)
                })
                .unwrap_or(0),
            _ => 0,
        }
    };

    let mut requests: u64 = 0;
    let mut input_tokens: u64 = 0;
    let mut output_tokens: u64 = 0;
    let mut cache_read_tokens: u64 = 0;
    let mut cache_write_tokens: u64 = 0;
    let mut cost: f64 = 0.0;
    let mut priced: u64 = 0;
    let mut matched: u64 = 0;
    let mut first_ms: Option<i128> = None;
    let mut last_ms: Option<i128> = None;

    for row in rows {
        let id = row.get("modelProviderId").and_then(Value::as_str);
        let row_group = row
            .get("groupId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| id.and_then(|i| index.get(i).copied()))
            .or_else(|| id.map(|i| i.split_once("::").map(|(g, _)| g).unwrap_or(i)));
        if row_group != Some(group) {
            continue;
        }
        matched += 1;
        let req_count = row
            .get("providerRequestCount")
            .and_then(Value::as_u64)
            .filter(|n| *n > 0)
            .unwrap_or(1);
        requests += req_count;
        input_tokens += count_u64(row.get("inputTokens"));
        output_tokens += count_u64(row.get("outputTokens"));
        cache_read_tokens += count_u64(row.get("cacheReadTokens"));
        cache_write_tokens += count_u64(row.get("cacheWriteTokens"));
        if let Some(c) = row
            .get("estimatedCostUsd")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v >= 0.0)
        {
            cost += c;
            priced += 1;
        }
        if let Some(at_str) = row.get("at").and_then(Value::as_str)
            && let Ok(dt) =
                time::OffsetDateTime::parse(at_str, &time::format_description::well_known::Rfc3339)
        {
            let ts = dt.unix_timestamp_nanos();
            first_ms = Some(first_ms.map_or(ts, |prev| prev.min(ts)));
            last_ms = Some(last_ms.map_or(ts, |prev| prev.max(ts)));
        }
    }

    let suffix = if matched == 0 {
        "没有匹配记录，不代表账户没有消费。"
    } else if priced < matched {
        "部分记录缺少价格，未显示费用合计。"
    } else {
        "费用为本地估算。"
    };
    let note = format!(
        "仅统计本次读取的日志中通过 Peer Agent 发出的用量（默认最多最近 5000 条全渠道记录），不代表完整历史或厂商账户总账；渠道换账号前的历史记录仍可能包含在内。{suffix}"
    );

    let mut out = Map::new();
    out.insert("source".into(), json!("local"));
    out.insert("scope".into(), json!("local_only"));
    out.insert("requests".into(), json!(requests));
    out.insert("inputTokens".into(), json!(input_tokens));
    out.insert("outputTokens".into(), json!(output_tokens));
    out.insert("cacheReadTokens".into(), json!(cache_read_tokens));
    out.insert("cacheWriteTokens".into(), json!(cache_write_tokens));
    if matched > 0 && priced == matched {
        out.insert("estimatedCostUsd".into(), json!(cost));
    }
    if let Some(ts) = first_ms
        && let Ok(dt) = time::OffsetDateTime::from_unix_timestamp_nanos(ts)
        && let Ok(s) = dt.format(&time::format_description::well_known::Rfc3339)
    {
        out.insert("from".into(), json!(s));
    }
    if let Some(ts) = last_ms
        && let Ok(dt) = time::OffsetDateTime::from_unix_timestamp_nanos(ts)
        && let Ok(s) = dt.format(&time::format_description::well_known::Rfc3339)
    {
        out.insert("to".into(), json!(s));
    }
    out.insert("note".into(), json!(note));
    Value::Object(out)
}

/// Fetches account usage / subscription quota + local usage + local monthly spend budget
/// for `provider_id`, matching the desktop `llm:quota` contract 100%.
pub async fn fetch_account_usage(
    home: &Path,
    provider_id: &str,
    force: bool,
    cancel: &CancellationToken,
) -> Value {
    if provider_id.trim().is_empty() {
        return json!({
            "success": false,
            "status": "invalid_request",
            "error": "provider id required",
            "fetchedAt": now_iso(),
        });
    }

    let providers = match list_providers(home) {
        Ok(list) => list,
        Err(_) => {
            return json!({
                "success": false,
                "status": "fetch_failed",
                "providerId": provider_id,
                "fetchedAt": now_iso(),
            });
        }
    };
    let Some(provider) = providers
        .iter()
        .find(|p| p["id"].as_str() == Some(provider_id))
        .cloned()
    else {
        return json!({ "success": false, "status": "provider_not_found" });
    };

    let identity = account_usage_identity(Some(&provider));
    let is_current = || {
        list_providers(home).ok().is_some_and(|list| {
            let found = list.iter().find(|p| p["id"].as_str() == Some(provider_id));
            account_usage_identity(found) == identity
        })
    };
    let changed = || {
        json!({
            "success": false,
            "status": "account_changed",
            "providerId": provider_id,
        })
    };

    let auth_method = provider
        .get("authMethod")
        .and_then(Value::as_str)
        .unwrap_or("api_key");
    let channel_id = provider.get("channelId").and_then(Value::as_str);
    let group_id = provider
        .get("groupId")
        .or_else(|| provider.get("id"))
        .and_then(Value::as_str)
        .unwrap_or(provider_id);
    let cred_id = provider
        .get("credentialId")
        .and_then(Value::as_str)
        .unwrap_or(group_id);

    let cache_key = json!([
        home.display().to_string(),
        cred_id,
        auth_method,
        channel_id,
        provider.get("baseUrl"),
        provider.get("accountUsageRevision"),
        provider.get("oauthStatus").and_then(|s| s.get("accountId")),
        provider.get("oauthStatus").and_then(|s| s.get("email")),
    ])
    .to_string();

    let mut snapshot: Value;
    if let Some(expected_channel) = legacy_channel_for_auth(auth_method)
        && channel_id.is_none_or(|c| c == expected_channel)
    {
        let disconnected = provider
            .get("oauthStatus")
            .and_then(|s| s.get("status"))
            .and_then(Value::as_str)
            == Some("disconnected");
        if disconnected {
            snapshot = json!({
                "success": false,
                "status": "not_logged_in",
                "error": "Not logged in",
                "fetchedAt": now_iso(),
            });
        } else {
            let cached = if !force {
                QUOTA_CACHE
                    .lock()
                    .ok()
                    .and_then(|g| {
                        g.get(&cache_key)
                            .filter(|e| e.expires_at > now_ms())
                            .map(|e| e.result.clone())
                    })
                    .or_else(|| {
                        LAST_SUCCESS
                            .lock()
                            .ok()
                            .and_then(|g| g.get(&cache_key).cloned())
                    })
            } else {
                None
            };

            if let Some(mut hit) = cached {
                if let Some(obj) = hit.as_object_mut() {
                    obj.insert("cached".into(), json!(true));
                }
                snapshot = hit;
            } else {
                match subscription_quota::fetch_observation(home, group_id, cancel).await {
                    Ok(obs) => {
                        let mut res = format_subscription_observation(auth_method, &obs);
                        if let Some(acc) = provider
                            .get("oauthStatus")
                            .and_then(|s| s.get("accountId"))
                            .and_then(Value::as_str)
                            && let Some(obj) = res.as_object_mut()
                        {
                            obj.insert("accountId".into(), json!(acc));
                        }
                        if let Ok(mut g) = QUOTA_CACHE.lock() {
                            g.insert(
                                cache_key.clone(),
                                CacheEntry {
                                    expires_at: now_ms().saturating_add(QUOTA_TTL_MS),
                                    result: res.clone(),
                                },
                            );
                        }
                        if let Ok(mut g) = LAST_SUCCESS.lock() {
                            g.insert(cache_key.clone(), res.clone());
                        }
                        snapshot = res;
                    }
                    Err(code) => {
                        let status = match code {
                            "subscription_unavailable" => "not_logged_in",
                            "auth_expired" => "session_expired",
                            "invalid_vendor_response" => "parse_failed",
                            "account_changed" => return changed(),
                            _ => "fetch_failed",
                        };
                        snapshot = json!({
                            "success": false,
                            "status": status,
                            "error": code,
                            "fetchedAt": now_iso(),
                        });
                    }
                }
            }
        }
    } else if auth_method == "api_key" && channel_id.is_some_and(vendor::supports_channel) {
        let cached = if !force {
            QUOTA_CACHE.lock().ok().and_then(|g| {
                g.get(&cache_key)
                    .filter(|e| e.expires_at > now_ms())
                    .map(|e| e.result.clone())
            })
        } else {
            None
        };
        if let Some(mut hit) = cached {
            if let Some(obj) = hit.as_object_mut() {
                obj.insert("cached".into(), json!(true));
            }
            snapshot = hit;
        } else {
            match UsageAccounts::source_revision(home) {
                Ok(stamp) => match vendor::fetch(home, group_id, &stamp, cancel).await {
                    Ok(facts) => {
                        let res = format_vendor_observation(&facts);
                        if let Ok(mut g) = QUOTA_CACHE.lock() {
                            g.insert(
                                cache_key.clone(),
                                CacheEntry {
                                    expires_at: now_ms().saturating_add(QUOTA_TTL_MS),
                                    result: res.clone(),
                                },
                            );
                        }
                        snapshot = res;
                    }
                    Err("account_changed") => return changed(),
                    Err("auth_expired") => {
                        snapshot = json!({
                            "success": false,
                            "status": "missing_credential",
                            "fetchedAt": now_iso(),
                        });
                    }
                    Err("endpoint_not_supported") => {
                        snapshot = unavailable_account_usage(channel_id);
                    }
                    Err(_) => {
                        snapshot = json!({
                            "success": false,
                            "status": "fetch_failed",
                            "fetchedAt": now_iso(),
                        });
                    }
                },
                Err(_) => {
                    snapshot = json!({
                        "success": false,
                        "status": "fetch_failed",
                        "fetchedAt": now_iso(),
                    });
                }
            }
        }
    } else {
        snapshot = unavailable_account_usage(channel_id);
    }

    if !is_current() {
        return changed();
    }

    if let Some(obj) = snapshot.as_object_mut() {
        obj.insert("providerId".into(), json!(provider_id));
        if let Some(cid) = channel_id {
            obj.insert("channelId".into(), json!(cid));
        }
        obj.insert("authMethod".into(), json!(auth_method));
        if let Some(rev) = provider.get("accountUsageRevision") {
            obj.insert("accountUsageRevision".into(), rev.clone());
        }
    }

    match read_recent_usage_rows(home) {
        Ok(rows) => {
            if !is_current() {
                return changed();
            }
            let local_usage = aggregate_local_usage(&provider, &providers, &rows);
            if let Some(obj) = snapshot.as_object_mut() {
                obj.insert("localUsage".into(), local_usage);
            }
        }
        Err(_) => {
            if !is_current() {
                return changed();
            }
            if let Some(obj) = snapshot.as_object_mut() {
                obj.insert("partial".into(), json!(true));
            }
        }
    }

    if provider.get("spendBudget").is_some_and(|v| !v.is_null())
        && let Ok(budget_view) = channel_budget(home, group_id, None)
        && let Some(local_budget) = budget_view.local_budget
        && is_current()
        && let Ok(val) = serde_json::to_value(local_budget)
        && let Some(obj) = snapshot.as_object_mut()
    {
        obj.insert("localBudget".into(), val);
    }

    snapshot
}

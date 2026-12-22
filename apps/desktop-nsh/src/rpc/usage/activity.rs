//! Core scopes the ledger and deduplicates native turns and opt-in CLI logs.
//! Never infer a channel's activity from an aggregate daily total.
use super::*;
use serde_json::json;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ActivityQuery {
    pub window: Option<&'static str>,
    pub engine: Option<String>,
    pub group: Option<String>,
    pub bot: Option<String>,
    pub logs: Vec<&'static str>,
}

impl ActivityQuery {
    pub fn params(&self) -> Value {
        let mut data = json!({"timezone":iana_time_zone::get_timezone().unwrap_or_else(|_|"UTC".into()),
            "filters":{"runtimeKind":self.engine,"groupId":self.group,"botId":self.bot,"limit":1},
            "includeDaily":true,"includeActivity":true,"localLogs":self.logs});
        if self.window == Some("14d") {
            let day = chrono::Local::now().date_naive() - chrono::Duration::days(13);
            if let Some(start) = day
                .and_hms_opt(0, 0, 0)
                .and_then(|t| t.and_local_timezone(chrono::Local).earliest())
            {
                data["filters"]["from"] = json!(start.to_rfc3339());
                data["filters"]["until"] = json!(chrono::Utc::now().to_rfc3339());
            }
        } else {
            data["window"] = json!(self.window)
        }
        data
    }
}

fn amount(row: &Value) -> u64 {
    (row["costByCurrency"]["USD"]
        .as_f64()
        .or_else(|| row["estimatedCostUsd"].as_f64())
        .unwrap_or_default()
        * 100.)
        .round() as u64
}

/// Prefer Core's filtered activity (not its paginated detail rows). Legacy
/// unindexed ledgers must never impersonate a filtered response.
pub fn project(
    base: &UnifiedUsageState,
    snap: &Value,
    query: &ActivityQuery,
    facet: &str,
) -> UnifiedUsageState {
    let mut out = base.clone();
    if let Some(group) = &query.group {
        out.channels.retain(|c| &c.id == group);
    }
    if let Some(engine) = &query.engine {
        out.channels.retain(|c| {
            &c.runtime_kind == engine
                || &c.channel_id == engine
                || (engine == "acp"
                    && !matches!(c.runtime_kind.as_str(), "peer" | "codex" | "claude_code"))
        });
    }
    let activity = &snap["activity"];
    let totals = &activity["totals"];
    if !totals.is_object()
        || (totals["observations"] == 0 && snap["l1"]["coverage"]["partial"] == true)
    {
        // Only an explicitly tagged, matching runtime can supply a filtered
        // fallback. Untagged legacy daily aggregates must remain unfiltered.
        if (query.engine.is_none()
            || query.engine.as_ref().is_some_and(|e| {
                e != "peer" && base.daily_points.iter().any(|p| &p.runtime_kind == e)
            }))
            && query.group.is_none()
            && query.bot.is_none()
            && query.logs.is_empty()
            && !base.daily_points.is_empty()
            && matches!(query.window, Some("7d" | "14d" | "30d"))
        {
            let days = match query.window {
                Some("7d") => 7,
                Some("14d") => 14,
                _ => 30,
            };
            let mut fallback = base.period(days, query.engine.as_deref().unwrap_or("all"));
            if query.engine.is_some() {
                fallback.attribution.clear()
            }
            fallback.data_source_note = "local".into();
            return fallback;
        }
        return UnifiedUsageState {
            channels: out.channels,
            currency_catalog: out.currency_catalog,
            data_source_note: "unavailable".into(),
            ..Default::default()
        };
    }
    out.data_source_note.clear();
    out.total_tokens = json_as_u64(&totals["totalTokens"]).unwrap_or_default();
    out.total_calls = json_as_u64(&totals["providerRequestCount"]).unwrap_or_default() as u32;
    out.total_cost_usd_cents = amount(totals);
    let cache = totals["cacheReadTokens"].as_u64().unwrap_or_default();
    let input = totals["inputTokens"].as_u64().unwrap_or_default();
    out.cache_hit_rate_pct = cache
        .saturating_mul(100)
        .checked_div(input + cache)
        .unwrap_or_default() as u8;
    out.attribution = activity[facet]
        .as_array()
        .into_iter()
        .flatten()
        .map(|row| {
            let key = row["key"].as_str().unwrap_or("");
            let tokens = row["totalTokens"].as_u64().unwrap_or_default();
            let channel = base
                .channels
                .iter()
                .find(|c| row["groupId"] == c.id || key == c.id);
            let name = channel.map(|c| c.name.clone()).unwrap_or_default();
            let label = if facet == "byChannel" && !name.is_empty() {
                name.clone()
            } else if key.is_empty() || crate::rpc::looks_like_uuid(key) {
                "未归类".into()
            } else {
                key.to_owned()
            };
            UsageAttributionRow {
                label,
                sub_label: if facet == "byChannel" {
                    String::new()
                } else {
                    name
                },
                tokens,
                share_pct: tokens
                    .saturating_mul(100)
                    .checked_div(out.total_tokens)
                    .unwrap_or_default()
                    .min(100) as u8,
                cost_usd_cents: amount(row),
            }
        })
        .collect();
    let rows: Vec<_> = activity["trend"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| {
            let mut row = r.clone();
            row["date"] = row["period"].clone();
            row["requestCount"] = row["providerRequestCount"].clone();
            row["estimatedCostUsd"] = json!(amount(r) as f64 / 100.);
            row
        })
        .collect();
    out.daily_points.clear();
    out.heatmap.clear();
    merge_usage_snapshot(&mut out, None, None, Some(&json!({"days":rows})));
    if activity["interval"] == "hour" {
        for point in &mut out.daily_points {
            point.short_label = crate::local_time::display(&point.date);
        }
    }
    out
}

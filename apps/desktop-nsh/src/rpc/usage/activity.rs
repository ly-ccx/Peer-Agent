//! Core scopes the ledger and deduplicates native turns and opt-in CLI logs.
//! Never infer a channel's activity from an aggregate daily total.
use super::*;
use peer_contract::wire::{DailyUsage, LedgerTotals, UsageRow, UsageSnapshot};

pub use peer_contract::params::{
    UsageActivityFiltersParams as ActivityFilters, UsageSnapshotQueryParams as UsageSnapshotParams,
};

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ActivityQuery {
    pub window: Option<&'static str>,
    pub engine: Option<String>,
    pub group: Option<String>,
    pub bot: Option<String>,
    pub logs: Vec<&'static str>,
}

impl ActivityQuery {
    pub fn compatible_group(&self) -> Option<&str> {
        self.group
            .as_deref()
            .filter(|_| self.engine.as_deref().is_none_or(|k| k == "peer"))
    }

    pub fn params(&self) -> UsageSnapshotParams {
        use chrono::Datelike;
        let (from, until, window) = if self.window == Some("14d") || self.window == Some("16w") {
            let today = chrono::Local::now().date_naive();
            let day = if self.window == Some("16w") {
                let mon = today
                    - chrono::Duration::days(i64::from(today.weekday().num_days_from_monday()));
                mon - chrono::Duration::weeks(15)
            } else {
                today - chrono::Duration::days(13)
            };
            let start = day
                .and_hms_opt(0, 0, 0)
                .and_then(|t| t.and_local_timezone(chrono::Local).earliest())
                .map(|t| t.to_rfc3339());
            (start, Some(chrono::Utc::now().to_rfc3339()), None)
        } else {
            (None, None, self.window.map(str::to_owned))
        };
        UsageSnapshotParams {
            window,
            timezone: Some(iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".into())),
            filters: Some(ActivityFilters {
                runtime_kind: self.engine.clone(),
                group_id: self.compatible_group().map(str::to_owned),
                bot_id: self.bot.clone(),
                from,
                until,
                limit: 1,
            }),
            include_daily: Some(true),
            include_activity: Some(true),
            local_logs: self.logs.iter().copied().map(str::to_owned).collect(),
            ..Default::default()
        }
    }
}

pub(super) fn amount_row(row: &UsageRow) -> Option<u64> {
    let price = row
        .cost_by_currency
        .as_ref()
        .and_then(|m| m.get("USD"))
        .and_then(money_f64)
        .or_else(|| row.estimated_cost_usd.as_ref().and_then(Number::as_f64))
        .or_else(|| row.cost_usd.as_ref().and_then(Number::as_f64))?;
    if price == 0. && row.missing_prices.unwrap_or_default() > 0 {
        return None;
    }
    Some((price * 100.).round() as u64)
}

fn totals_cost(totals: &LedgerTotals) -> NativeCosts {
    NativeCosts::from_map(
        totals.cost_by_currency.as_ref(),
        totals.missing_prices,
        None,
    )
}

/// Prefer Core's filtered activity (not its paginated detail rows). Legacy
/// unindexed ledgers must never impersonate a filtered response.
pub fn project(
    base: &UnifiedUsageState,
    snap: &UsageSnapshot,
    query: &ActivityQuery,
    facet: &str,
) -> UnifiedUsageState {
    let mut out = base.clone();
    if let Some(group) = query.compatible_group() {
        out.channels.retain(|c| c.id == group);
    }
    if let Some(engine) = &query.engine {
        out.channels.retain(|c| {
            &c.runtime_kind == engine
                || &c.channel_id == engine
                || (engine == "acp"
                    && !matches!(c.runtime_kind.as_str(), "peer" | "codex" | "claude_code"))
        });
    }
    let activity = snap.activity.as_ref();
    let totals = activity.and_then(|a| a.totals.as_ref());
    let partial_empty = totals.is_some_and(|t| t.observations == Some(0))
        && snap
            .l1
            .as_ref()
            .and_then(|l| l.coverage.as_ref())
            .and_then(|c| c.partial)
            == Some(true);
    let Some(totals) = totals.filter(|_| !partial_empty) else {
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
                fallback.attribution.clear();
            }
            fallback.data_source_note = "local".into();
            return fallback;
        }
        return UnifiedUsageState {
            hourly: query.window == Some("5h"),
            channels: out.channels,
            data_source_note: "unavailable".into(),
            ..Default::default()
        };
    };
    let activity = activity.unwrap();
    out.data_source_note.clear();
    out.total_tokens = count(totals.total_tokens.as_ref()).unwrap_or_default();
    out.total_calls = totals.provider_request_count.unwrap_or_default() as u32;
    out.total_cost = totals_cost(totals);
    out.priced = !out.total_cost.0.is_empty();
    out.hourly = activity.interval.as_deref() == Some("hour") || query.window == Some("5h");
    out.engines = activity
        .by_runtime
        .as_deref()
        .unwrap_or_default()
        .iter()
        .filter_map(|r| r.key.clone())
        .collect();
    let cache = count(totals.cache_read_tokens.as_ref()).unwrap_or_default();
    let input = count(totals.input_tokens.as_ref()).unwrap_or_default();
    out.cache_hit_rate_pct = cache
        .saturating_mul(100)
        .checked_div(input + cache)
        .unwrap_or_default() as u8;
    let facet_rows = match facet {
        "byRuntime" => activity.by_runtime.as_deref(),
        "byChannel" => activity.by_channel.as_deref(),
        "byRole" => activity.by_role.as_deref(),
        "byModel" => activity.by_model.as_deref(),
        _ => None,
    }
    .unwrap_or_default();
    // Deduplicate attribution rows sharing the same display name (e.g. `gpt-6.3-astra`
    // reported across 3 channels/engines on the "Model" tab — r45 Screenshot #9).
    let mut merged: BTreeMap<String, (UsageAttributionRow, std::collections::BTreeSet<String>)> =
        BTreeMap::new();
    for row in facet_rows {
        let key = row.key.as_deref().unwrap_or("");
        let tokens = count(row.total_tokens.as_ref()).unwrap_or_default();
        let channel = base
            .channels
            .iter()
            .find(|c| row.group_id.as_deref() == Some(c.id.as_str()) || key == c.id);
        let name = channel.map(|c| c.name.clone()).unwrap_or_default();
        let label = if facet == "byChannel" && !name.is_empty() {
            name.clone()
        } else if facet == "byRuntime" || facet == "byChannel" {
            base.channels
                .iter()
                .find(|c| c.channel_id == key || c.runtime_kind == key)
                .map(|c| c.name.clone())
                .unwrap_or_else(|| {
                    if facet == "byRuntime" {
                        crate::ui::icons::runtime_brand_label(key)
                    } else {
                        "未识别渠道".into()
                    }
                })
        } else if key.is_empty() || crate::rpc::looks_like_uuid(key) {
            "未归类".into()
        } else {
            key.trim().to_owned()
        };
        let norm_key = if facet == "byModel" {
            label.to_ascii_lowercase()
        } else {
            label.clone()
        };
        let cost = NativeCosts::read_row(row);
        let src_id = if !name.is_empty() {
            name.clone()
        } else {
            row.group_id
                .clone()
                .or_else(|| row.runtime.clone())
                .unwrap_or_default()
        };
        let entry = merged.entry(norm_key).or_insert_with(|| {
            (
                UsageAttributionRow {
                    label: label.clone(),
                    sub_label: if facet == "byChannel" {
                        String::new()
                    } else {
                        name.clone()
                    },
                    tokens: 0,
                    share_pct: 0,
                    priced: false,
                    cost: NativeCosts::default(),
                },
                std::collections::BTreeSet::new(),
            )
        });
        entry.0.tokens = entry.0.tokens.saturating_add(tokens);
        if !cost.0.is_empty() {
            entry.0.cost.merge_from(&cost);
            entry.0.priced = true;
        }
        if !src_id.is_empty() {
            entry.1.insert(src_id);
        }
    }
    let mut attribution: Vec<UsageAttributionRow> = merged
        .into_values()
        .map(|(mut r, sources)| {
            if facet == "byModel" && sources.len() > 1 {
                r.sub_label = format!("{} 个渠道", sources.len());
            } else if facet == "byModel" && sources.len() == 1 && r.sub_label.is_empty() {
                r.sub_label = sources.into_iter().next().unwrap_or_default();
            }
            r.share_pct = r
                .tokens
                .saturating_mul(100)
                .checked_div(out.total_tokens)
                .unwrap_or_default()
                .min(100) as u8;
            r
        })
        .collect();
    attribution.sort_by(|a, b| b.tokens.cmp(&a.tokens).then_with(|| a.label.cmp(&b.label)));
    out.attribution = attribution;
    let trend_rows: Vec<UsageRow> = activity
        .trend
        .as_deref()
        .unwrap_or_default()
        .iter()
        .cloned()
        .map(|mut row| {
            if row.date.is_none() {
                row.date.clone_from(&row.period);
            }
            if row.request_count.is_none() {
                row.request_count = row.provider_request_count.clone();
            }
            row
        })
        .collect();
    out.daily_points.clear();
    out.heatmap.clear();
    merge_usage_snapshot(&mut out, None, None, Some(&DailyUsage::Rows(trend_rows)));
    if activity.interval.as_deref() == Some("hour") {
        for point in &mut out.daily_points {
            point.short_label = crate::local_time::display(&point.date);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn price_presence() {
        let mut q = ActivityQuery {
            group: Some("llm".into()),
            window: Some("5h"),
            ..Default::default()
        };
        assert_eq!(q.params().filters.unwrap().group_id.as_deref(), Some("llm"));
        q.engine = Some("omp".into());
        assert!(q.params().filters.unwrap().group_id.is_none());
        assert!(project(&Default::default(), &UsageSnapshot::default(), &q, "byRole").hourly);
        let empty: UsageRow = serde_json::from_value(json!({})).unwrap();
        let zero: UsageRow = serde_json::from_value(json!({"estimatedCostUsd":0})).unwrap();
        let missing: UsageRow =
            serde_json::from_value(json!({"missingPrices":1,"estimatedCostUsd":0})).unwrap();
        assert_eq!(amount_row(&empty), None);
        assert_eq!(amount_row(&zero), Some(0));
        assert_eq!(amount_row(&missing), None);
    }

    #[test]
    fn r45_model_attribution_deduplicates_same_model_across_channels() {
        let base = UnifiedUsageState {
            channels: vec![
                QuotaChannelCard {
                    id: "grp-a".into(),
                    name: "渠道 A".into(),
                    ..Default::default()
                },
                QuotaChannelCard {
                    id: "grp-b".into(),
                    name: "渠道 B".into(),
                    ..Default::default()
                },
                QuotaChannelCard {
                    id: "grp-c".into(),
                    name: "渠道 C".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let snap: UsageSnapshot = serde_json::from_value(json!({
            "activity": {
                "interval": "day",
                "totals": {"totalTokens": 1000, "providerRequestCount": 10, "costByCurrency": {"USD": 10.0}},
                "byModel": [
                    {"key": "gpt-6.3-astra", "groupId": "grp-a", "totalTokens": 500, "costByCurrency": {"USD": 5.0}},
                    {"key": "gpt-6.3-astra", "groupId": "grp-b", "totalTokens": 300, "costByCurrency": {"USD": 3.0}},
                    {"key": "GPT-6.3-Astra", "groupId": "grp-c", "totalTokens": 200, "costByCurrency": {"USD": 2.0}}
                ]
            }
        }))
        .unwrap();
        let out = project(
            &base,
            &snap,
            &ActivityQuery {
                window: Some("weekly"),
                ..Default::default()
            },
            "byModel",
        );
        assert_eq!(out.attribution.len(), 1);
        assert_eq!(out.attribution[0].label, "gpt-6.3-astra");
        assert_eq!(out.attribution[0].tokens, 1000);
        assert_eq!(out.attribution[0].share_pct, 100);
        assert_eq!(out.attribution[0].sub_label, "3 个渠道");
        assert_eq!(out.attribution[0].cost.label(), "$10.00");
    }
}

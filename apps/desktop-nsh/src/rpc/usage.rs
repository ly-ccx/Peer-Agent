//! Typed Wave 4 four-layer unified usage, multi-window quota cards (Codex single-window
//! independent reset, GLM 5h+weekly dual dimensions, Grok weekly cycle), daily cost/token
//! activity series, attribution, heatmap, and ADR 142 offline USD/CNY reference catalog.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ui::theme::StatusTone;

/// Health classification for quota windows & channels (tightest-first sort order).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
pub enum QuotaHealth {
    Danger = 0,
    Warn = 1,
    #[default]
    Ok = 2,
    Muted = 3,
}

impl QuotaHealth {
    pub fn from_remaining_pct(remaining: Option<u8>) -> Self {
        match remaining {
            None => Self::Muted,
            Some(v) if v <= 10 => Self::Danger,
            Some(v) if v <= 30 => Self::Warn,
            Some(_) => Self::Ok,
        }
    }

    pub const fn tone(self) -> StatusTone {
        match self {
            Self::Danger => StatusTone::Danger,
            Self::Warn => StatusTone::Warn,
            Self::Ok => StatusTone::Good,
            Self::Muted => StatusTone::Neutral,
        }
    }
}

/// Single independent quota window inside a channel (each window owns its own reset countdown!).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct QuotaWindowItem {
    pub id: String,
    pub label: String,
    pub window_kind: String,
    pub remaining_pct: Option<u8>,
    pub reset_countdown: String,
    pub reset_at_iso: Option<String>,
    pub detail_note: Option<String>,
    pub health: QuotaHealth,
    pub is_bottleneck: bool,
}

/// Single channel quota card shared by `UsageQuotaModal` and `Settings -> Usage`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct QuotaChannelCard {
    pub id: String,
    pub name: String,
    pub channel_id: String,
    pub runtime_kind: String,
    pub plan_tier: Option<String>,
    pub freshness: String,
    pub effective_availability_pct: Option<u8>,
    pub balance_display: Option<String>,
    pub currency: String,
    pub health: QuotaHealth,
    pub summary_line: String,
    pub windows: Vec<QuotaWindowItem>,
}

impl QuotaChannelCard {
    /// Tightest remaining percentage across all windows (used for tightest-first sorting).
    pub fn tightest_remaining_pct(&self) -> u8 {
        self.windows
            .iter()
            .filter_map(|w| w.remaining_pct)
            .min()
            .or(self.effective_availability_pct)
            .unwrap_or(101)
    }
}

/// Sorts channel quota cards strictly by tightest availability first:
/// `Danger` -> `Warn` -> `Ok` -> `Muted`, then lowest remaining percentage ascending.
pub fn sort_quota_channels(channels: &mut [QuotaChannelCard]) {
    channels.sort_by(|a, b| {
        a.health
            .cmp(&b.health)
            .then_with(|| a.tightest_remaining_pct().cmp(&b.tightest_remaining_pct()))
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// Single day bar inside the daily cost/token activity chart.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DailyActivityPoint {
    pub date: String,
    pub short_label: String,
    pub total_tokens: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cost_usd_cents: u64,
    pub calls: u32,
    pub runtime_kind: String,
}

/// Attribution row (per model, channel, or workspace).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UsageAttributionRow {
    pub label: String,
    pub sub_label: String,
    pub tokens: u64,
    pub cost_usd_cents: u64,
    pub share_pct: u8,
}

/// Single day intensity cell in the usage heatmap (`0..=4`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UsageHeatmapCell {
    pub date: String,
    pub level: u8,
    pub calls: u32,
}

/// Offline multi-currency reference rate catalog (ADR 142 — USD & CNY).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrencyRateCatalog {
    pub display_currency: String,
    /// Fixed-point rate: CNY cents per 100 USD cents (e.g. 724 = 7.24 CNY / USD).
    pub cny_per_usd_scaled_100: u64,
    pub source_label: String,
}

impl Default for CurrencyRateCatalog {
    fn default() -> Self {
        Self {
            display_currency: "USD".to_owned(),
            cny_per_usd_scaled_100: 724,
            source_label: "本地离线参考汇率目录 (1 USD ≈ 7.24 CNY)".to_owned(),
        }
    }
}

impl CurrencyRateCatalog {
    pub fn format_usd_cents(&self, usd_cents: u64) -> String {
        if self.display_currency.eq_ignore_ascii_case("CNY") {
            let cny_cents = (usd_cents * self.cny_per_usd_scaled_100) / 100;
            format!("¥{}.{:02}", cny_cents / 100, cny_cents % 100)
        } else {
            format!("${}.{:02}", usd_cents / 100, usd_cents % 100)
        }
    }
}

/// Complete unified usage & quota snapshot rendered by both `UsageQuotaModal` and `Settings -> Usage`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UnifiedUsageState {
    pub channels: Vec<QuotaChannelCard>,
    pub daily_points: Vec<DailyActivityPoint>,
    pub attribution: Vec<UsageAttributionRow>,
    pub heatmap: Vec<UsageHeatmapCell>,
    pub total_tokens: u64,
    pub total_cost_usd_cents: u64,
    pub total_calls: u32,
    pub cache_hit_rate_pct: u8,
    pub currency_catalog: CurrencyRateCatalog,
    pub data_source_note: String,
}

/// Formats compact human-readable token counts (`1.4M`, `328K`, `840`).
pub fn format_compact_tokens(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        format!("{:.1}M", tokens as f64 / 1_000_000.0)
    } else if tokens >= 1_000 {
        format!("{:.1}K", tokens as f64 / 1_000.0)
    } else {
        tokens.to_string()
    }
}

/// Reads a JSON number that may be encoded as either an integer (`u64`) or floating-point
/// (`f64`, e.g. SQLite/JS numeric totals emitted by `classic.usage.stats` / `classic.usage.daily`).
fn json_as_u64(val: &Value) -> Option<u64> {
    val.as_u64()
        .or_else(|| val.as_i64().map(|n| n.max(0) as u64))
        .or_else(|| val.as_f64().map(|f| f.round().max(0.0) as u64))
}

/// Decodes `usage.snapshot` / `classic.usage.stats` / `classic.usage.daily` payloads defensively,
/// aligned 1:1 with `crates/peer-runtime/src/usage_snapshot.rs` and `crates/peer-store/src/usage_queries.rs`.
pub fn merge_usage_snapshot(
    target: &mut UnifiedUsageState,
    snapshot_val: Option<&Value>,
    stats_val: Option<&Value>,
    daily_val: Option<&Value>,
) {
    if let Some(st) = stats_val {
        let totals = st.get("totals").filter(|v| v.is_object()).unwrap_or(st);
        if let Some(t) = totals
            .get("totalTokens")
            .or_else(|| totals.get("tokens"))
            .and_then(json_as_u64)
        {
            target.total_tokens = t;
        }
        if let Some(calls) = totals
            .get("requestCount")
            .or_else(|| totals.get("totalCalls"))
            .or_else(|| totals.get("calls"))
            .or_else(|| totals.get("conversationCount"))
            .and_then(json_as_u64)
        {
            target.total_calls = calls as u32;
        }
        if let Some(cost) = totals.get("estimatedCostUsd").and_then(Value::as_f64) {
            target.total_cost_usd_cents = (cost * 100.0).round().max(0.0) as u64;
        }
        let input_tokens = totals.get("inputTokens").and_then(json_as_u64).unwrap_or(0);
        let cache_read = totals
            .get("cacheReadTokens")
            .and_then(json_as_u64)
            .unwrap_or(0);
        let denom = input_tokens.saturating_add(cache_read);
        if let Some(pct) = cache_read.saturating_mul(100).checked_div(denom) {
            target.cache_hit_rate_pct = pct.min(100) as u8;
        }

        // Decode real attribution rows from `byModel` (fallback `byProvider`).
        let mut attr_rows = Vec::new();
        if let Some(by_model) = st.get("byModel").and_then(Value::as_array) {
            let total_denom = target.total_tokens.max(1);
            for row in by_model {
                let model_name = row
                    .get("model")
                    .or_else(|| row.get("label"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if model_name.is_empty() {
                    continue;
                }
                let provider_sub = row
                    .get("provider")
                    .or_else(|| row.get("channelId"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let tokens = row
                    .get("totalTokens")
                    .or_else(|| row.get("tokens"))
                    .and_then(json_as_u64)
                    .unwrap_or(0);
                let cost = row
                    .get("estimatedCostUsd")
                    .or_else(|| row.get("costUsd"))
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                attr_rows.push(UsageAttributionRow {
                    label: model_name.to_owned(),
                    sub_label: provider_sub,
                    tokens,
                    cost_usd_cents: (cost * 100.0).round().max(0.0) as u64,
                    share_pct: ((tokens.saturating_mul(100)) / total_denom).min(100) as u8,
                });
            }
        }
        if st["byModel"].is_array() {
            target.attribution = attr_rows;
        }
    }

    if let Some(snap) = snapshot_val {
        // Real `usage.snapshot` exposes top-level `quotaChannels` (fallback legacy `l2.channels`).
        if snap["schemaVersion"].is_number() {
            target.channels.clear();
        }
        let quota_arr = snap
            .get("quotaChannels")
            .and_then(Value::as_array)
            .or_else(|| {
                snap.get("l2")
                    .or_else(|| snap.get("quota"))
                    .and_then(|l2| l2.get("channels"))
                    .and_then(Value::as_array)
            });
        if let Some(arr) = quota_arr {
            let mut parsed = Vec::new();
            for ch in arr {
                let id = ch
                    .get("id")
                    .or_else(|| ch.get("channelId"))
                    .and_then(Value::as_str)
                    .unwrap_or("channel")
                    .to_owned();
                let name = ch
                    .get("displayName")
                    .or_else(|| ch.get("name"))
                    .or_else(|| ch.get("channelName"))
                    .and_then(Value::as_str)
                    .unwrap_or(&id)
                    .to_owned();
                let mut windows = Vec::new();
                if let Some(w_arr) = ch.get("windows").and_then(Value::as_array) {
                    for w in w_arr {
                        let rem = w
                            .get("remainingPct")
                            .or_else(|| w.get("remainingPercent"))
                            .and_then(json_as_u64)
                            .map(|n| n.min(100) as u8)
                            .or_else(|| {
                                w.get("usedPercent")
                                    .and_then(json_as_u64)
                                    .map(|u| 100u8.saturating_sub(u.min(100) as u8))
                            });
                        windows.push(QuotaWindowItem {
                            id: w
                                .get("id")
                                .and_then(Value::as_str)
                                .unwrap_or("window")
                                .to_owned(),
                            label: w
                                .get("label")
                                .and_then(Value::as_str)
                                .unwrap_or("窗口")
                                .to_owned(),
                            window_kind: w
                                .get("kind")
                                .or_else(|| w.get("window"))
                                .and_then(Value::as_str)
                                .unwrap_or("rolling")
                                .to_owned(),
                            remaining_pct: rem,
                            reset_countdown: w
                                .get("resetCountdown")
                                .or_else(|| w.get("resetsAt"))
                                .or_else(|| w.get("resetAt"))
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned(),
                            reset_at_iso: w
                                .get("resetsAt")
                                .or_else(|| w.get("resetAt"))
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                            detail_note: w
                                .get("detail")
                                .or_else(|| w.get("note"))
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                            health: QuotaHealth::from_remaining_pct(rem),
                            is_bottleneck: false,
                        });
                    }
                }
                let min_rem = windows
                    .iter()
                    .filter_map(|w| w.remaining_pct)
                    .min()
                    .or_else(|| {
                        ch.get("effectiveAvailabilityPercent")
                            .and_then(json_as_u64)
                            .map(|n| n.min(100) as u8)
                    });
                if let Some(min_val) = min_rem {
                    for w in &mut windows {
                        if w.remaining_pct == Some(min_val) {
                            w.is_bottleneck = true;
                            break;
                        }
                    }
                }
                let health = QuotaHealth::from_remaining_pct(min_rem);
                parsed.push(QuotaChannelCard {
                    id: id.clone(),
                    name,
                    channel_id: ch
                        .get("channelId")
                        .and_then(Value::as_str)
                        .unwrap_or(&id)
                        .to_owned(),
                    runtime_kind: ch
                        .get("runtime")
                        .or_else(|| ch.get("runtimeKind"))
                        .and_then(Value::as_str)
                        .unwrap_or("peer")
                        .to_owned(),
                    plan_tier: ch
                        .get("planTier")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    freshness: ch
                        .get("freshness")
                        .and_then(Value::as_str)
                        .unwrap_or("fresh")
                        .to_owned(),
                    effective_availability_pct: min_rem,
                    balance_display: ch
                        .get("balanceDisplay")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    currency: ch
                        .get("currency")
                        .and_then(Value::as_str)
                        .unwrap_or("USD")
                        .to_owned(),
                    health,
                    summary_line: ch
                        .get("summary")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    windows,
                });
            }
            sort_quota_channels(&mut parsed);
            target.channels = parsed;
        }
    }

    if let Some(daily) = daily_val
        && let Some(arr) = daily
            .get("days")
            .or_else(|| daily.get("items"))
            .and_then(Value::as_array)
        && !arr.is_empty()
    {
        let points: Vec<DailyActivityPoint> = arr
            .iter()
            .filter_map(|d| {
                let date = d.get("date").and_then(Value::as_str)?.to_owned();
                let short_label = date.get(5..).unwrap_or(&date).to_owned();
                let tokens = d
                    .get("totalTokens")
                    .or_else(|| d.get("tokens"))
                    .and_then(json_as_u64)
                    .unwrap_or(0);
                let cost = d
                    .get("estimatedCostUsd")
                    .or_else(|| d.get("costUsd"))
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let calls = d
                    .get("requestCount")
                    .or_else(|| d.get("calls"))
                    .and_then(json_as_u64)
                    .unwrap_or(0) as u32;
                Some(DailyActivityPoint {
                    date,
                    short_label,
                    total_tokens: tokens,
                    input_tokens: d.get("inputTokens").and_then(json_as_u64).unwrap_or(0),
                    output_tokens: d.get("outputTokens").and_then(json_as_u64).unwrap_or(0),
                    cache_read_tokens: d.get("cacheReadTokens").and_then(json_as_u64).unwrap_or(0),
                    cost_usd_cents: (cost * 100.0).round().max(0.0) as u64,
                    calls,
                    runtime_kind: d
                        .get("runtime")
                        .and_then(Value::as_str)
                        .unwrap_or("peer")
                        .to_owned(),
                })
            })
            .collect();

        // Derive heatmap cells from daily points if not already populated.
        let max_calls = points.iter().map(|p| p.calls).max().unwrap_or(1).max(1);
        target.heatmap = points
            .iter()
            .map(|p| {
                let level = if p.calls == 0 {
                    0
                } else {
                    (((p.calls as u64) * 4).div_ceil(max_calls as u64)).min(4) as u8
                };
                UsageHeatmapCell {
                    date: p.date.clone(),
                    level,
                    calls: p.calls,
                }
            })
            .collect();
        if target.total_calls == 0 {
            target.total_calls = points.iter().map(|p| p.calls).sum();
        }
        target.daily_points = points;
    }
}

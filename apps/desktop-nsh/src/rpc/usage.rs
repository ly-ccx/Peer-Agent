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
            source_label: "ADR 142 本地离线参考汇率目录 (1 USD ≈ 7.24 CNY)".to_owned(),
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

/// Decodes `usage.snapshot` / `classic.usage.stats` / `classic.usage.daily` payloads defensively.
pub fn merge_usage_snapshot(
    target: &mut UnifiedUsageState,
    snapshot_val: Option<&Value>,
    stats_val: Option<&Value>,
    daily_val: Option<&Value>,
) {
    if let Some(st) = stats_val {
        if let Some(t) = st
            .get("totalTokens")
            .or_else(|| st.get("tokens"))
            .and_then(Value::as_u64)
        {
            target.total_tokens = t;
        }
        if let Some(calls) = st
            .get("totalCalls")
            .or_else(|| st.get("calls"))
            .and_then(Value::as_u64)
        {
            target.total_calls = calls as u32;
        }
        if let Some(cost) = st.get("estimatedCostUsd").and_then(Value::as_f64) {
            target.total_cost_usd_cents = (cost * 100.0).round().max(0.0) as u64;
        }
    }
    if let Some(snap) = snapshot_val
        && let Some(l2) = snap.get("l2").or_else(|| snap.get("quota"))
        && let Some(arr) = l2.get("channels").and_then(Value::as_array)
        && !arr.is_empty()
    {
        let mut parsed = Vec::new();
        for ch in arr {
            let id = ch
                .get("id")
                .or_else(|| ch.get("channelId"))
                .and_then(Value::as_str)
                .unwrap_or("channel")
                .to_owned();
            let name = ch
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(&id)
                .to_owned();
            let mut windows = Vec::new();
            if let Some(w_arr) = ch.get("windows").and_then(Value::as_array) {
                for w in w_arr {
                    let rem = w
                        .get("remainingPct")
                        .or_else(|| w.get("remainingPercent"))
                        .and_then(Value::as_u64)
                        .map(|n| n.min(100) as u8);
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
                            .get("window")
                            .and_then(Value::as_str)
                            .unwrap_or("rolling")
                            .to_owned(),
                        remaining_pct: rem,
                        reset_countdown: w
                            .get("resetCountdown")
                            .or_else(|| w.get("resetAt"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                        reset_at_iso: w.get("resetAt").and_then(Value::as_str).map(str::to_owned),
                        detail_note: None,
                        health: QuotaHealth::from_remaining_pct(rem),
                        is_bottleneck: false,
                    });
                }
            }
            let min_rem = windows.iter().filter_map(|w| w.remaining_pct).min();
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
                channel_id: id,
                runtime_kind: ch
                    .get("runtime")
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
                balance_display: None,
                currency: "USD".to_owned(),
                health,
                summary_line: String::new(),
                windows,
            });
        }
        sort_quota_channels(&mut parsed);
        target.channels = parsed;
    }
    if let Some(daily) = daily_val
        && let Some(arr) = daily
            .get("days")
            .or_else(|| daily.get("items"))
            .and_then(Value::as_array)
        && !arr.is_empty()
    {
        target.daily_points = arr
            .iter()
            .filter_map(|d| {
                let date = d.get("date").and_then(Value::as_str)?.to_owned();
                let short_label = date.get(5..).unwrap_or(&date).to_owned();
                let tokens = d
                    .get("totalTokens")
                    .or_else(|| d.get("tokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let cost = d.get("costUsd").and_then(Value::as_f64).unwrap_or(0.0);
                Some(DailyActivityPoint {
                    date,
                    short_label,
                    total_tokens: tokens,
                    input_tokens: d.get("inputTokens").and_then(Value::as_u64).unwrap_or(0),
                    output_tokens: d.get("outputTokens").and_then(Value::as_u64).unwrap_or(0),
                    cache_read_tokens: d
                        .get("cacheReadTokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    cost_usd_cents: (cost * 100.0).round().max(0.0) as u64,
                    calls: d.get("calls").and_then(Value::as_u64).unwrap_or(0) as u32,
                    runtime_kind: d
                        .get("runtime")
                        .and_then(Value::as_str)
                        .unwrap_or("peer")
                        .to_owned(),
                })
            })
            .collect();
    }
}

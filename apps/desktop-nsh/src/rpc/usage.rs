//! Typed Wave 4 four-layer unified usage, multi-window quota cards (Codex single-window
//! independent reset, GLM 5h+weekly dual dimensions, Grok weekly cycle), daily cost/token
//! activity series, attribution, heatmap, and ADR 142 offline USD/CNY reference catalog.

#![forbid(unsafe_code)]

pub mod activity;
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
            Self::Danger => StatusTone::Error,
            Self::Warn => StatusTone::Warning,
            Self::Ok => StatusTone::Success,
            Self::Muted => StatusTone::Idle,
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
    pub(crate) fn has_reading(&self) -> bool {
        self.effective_availability_pct.is_some()
            || self.balance_display.is_some()
            || !self.windows.is_empty()
    }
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
    pub cost: NativeCosts,
    pub priced: bool,
    pub calls: u32,
    pub runtime_kind: String,
}

/// Attribution row (per model, channel, or workspace).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UsageAttributionRow {
    pub label: String,
    pub sub_label: String,
    pub tokens: u64,
    pub cost: NativeCosts,
    pub priced: bool,
    pub share_pct: u8,
}

/// Single day intensity cell in the usage heatmap (`0..=4`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UsageHeatmapCell {
    pub date: String,
    pub level: u8,
    pub calls: u32,
}

/// ADR 153. Keep charged amounts in their original currencies. Legacy USD
/// fields are a fallback only when Core did not send per-currency amounts.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NativeCosts(pub std::collections::BTreeMap<String, u64>);
impl NativeCosts {
    pub fn usd(cents: u64) -> Self {
        Self([("USD".into(), cents)].into())
    }
    fn read(row: &Value) -> Self {
        let mut items = std::collections::BTreeMap::new();
        if let Some(costs) = row["costByCurrency"].as_object().filter(|m| !m.is_empty()) {
            for (code, v) in costs {
                if code.len() == 3
                    && code.bytes().all(|c| c.is_ascii_uppercase())
                    && let Some(price) = v.as_f64().filter(|v| {
                        *v >= 0.
                            && (*v != 0. || row["missingPrices"].as_u64().unwrap_or_default() == 0)
                    })
                {
                    items.insert(code.clone(), (price * 100.).round() as u64);
                }
            }
            return Self(items);
        }
        activity::amount(row).map(Self::usd).unwrap_or_default()
    }
    pub fn single(&self) -> u64 {
        if self.0.len() == 1 {
            self.0.values().next().copied().unwrap_or_default()
        } else {
            0
        }
    }
    pub fn label(&self) -> String {
        if self.0.is_empty() {
            return "—".into();
        }
        let mut rows = self.0.iter().collect::<Vec<_>>();
        rows.sort_by_key(|(k, _)| k.as_str() != "USD");
        rows.into_iter()
            .map(|(code, c)| {
                let prefix = match code.as_str() {
                    "USD" => "$".into(),
                    "CNY" => "¥".into(),
                    other => format!("{other} "),
                };
                format!("{prefix}{}.{:02}", c / 100, c % 100)
            })
            .collect::<Vec<_>>()
            .join(" + ")
    }
}
#[test]
fn original_currency_totals() {
    use serde_json::json;
    for (v, expected) in [
        (json!({"USD":12.4}), "$12.40"),
        (json!({"CNY":18.5}), "¥18.50"),
        (json!({"USD":12.4,"CNY":18.5}), "$12.40 + ¥18.50"),
    ] {
        assert_eq!(
            NativeCosts::read(&json!({"costByCurrency":v,"estimatedCostUsd":12.4})).label(),
            expected
        );
    }
    assert_eq!(NativeCosts::default().label(), "—");
}

/// Complete unified usage & quota snapshot rendered by both `UsageQuotaModal` and `Settings -> Usage`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UnifiedUsageState {
    pub quota_loading: bool,
    pub quota_error: bool,
    pub channels: Vec<QuotaChannelCard>,
    pub daily_points: Vec<DailyActivityPoint>,
    pub attribution: Vec<UsageAttributionRow>,
    pub heatmap: Vec<UsageHeatmapCell>,
    pub total_tokens: u64,
    pub total_cost: NativeCosts,
    pub priced: bool,
    pub hourly: bool,
    pub engines: Vec<String>,
    pub total_calls: u32,
    pub cache_hit_rate_pct: u8,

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
        target.total_cost = NativeCosts::read(totals);
        target.priced = !target.total_cost.0.is_empty();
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
                    .get("providerName")
                    .or_else(|| row.get("provider"))
                    .or_else(|| row.get("channelId"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let tokens = row
                    .get("totalTokens")
                    .or_else(|| row.get("tokens"))
                    .and_then(json_as_u64)
                    .unwrap_or(0);
                let cost = NativeCosts::read(row);
                attr_rows.push(UsageAttributionRow {
                    label: model_name.to_owned(),
                    sub_label: provider_sub,
                    tokens,
                    priced: !cost.0.is_empty(),
                    cost,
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
                                .or_else(|| w.get("id"))
                                .or_else(|| w.get("window"))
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
                                .map(crate::local_time::date_time)
                                .unwrap_or_default(),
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
                        .or_else(|| {
                            ch.get("channelId")
                                .filter(|_| ch["sourceKind"] == "runtime")
                        })
                        .and_then(Value::as_str)
                        .unwrap_or("peer")
                        .replace("claude-code", "claude_code"),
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
                        .map(str::to_owned)
                        .or_else(|| vendor_amounts(ch)),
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
            // A ledger snapshot is not authoritative about other quota scopes.
            for card in parsed {
                merge_card(target, card);
            }
            sort_quota_channels(&mut target.channels);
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
                let cost = NativeCosts::read(d);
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
                    priced: !cost.0.is_empty(),
                    cost,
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

/// The Core projects L3 subscription and L4 vendor facts into quotaChannels.
/// Budgets are keyed by provider group, not by vendor (two accounts can share a vendor).
pub fn reconcile_budget_cards(
    target: &mut UnifiedUsageState,
    providers: &[super::LlmProviderRecord],
) {
    target.channels.retain(|c| {
        c.runtime_kind != "peer"
            || providers.iter().any(|p| p.group_id == c.id)
            || c.id == c.channel_id
    });
    for provider in providers {
        let group = &provider.group_id;
        if group.is_empty() {
            continue;
        }
        let i = target
            .channels
            .iter()
            .position(|c| c.runtime_kind == "peer" && &c.id == group);
        let card = if let Some(i) = i {
            &mut target.channels[i]
        } else {
            target.channels.push(QuotaChannelCard {
                id: group.clone(),
                name: provider.name.clone(),
                channel_id: provider.channel_id.clone(),
                runtime_kind: "peer".into(),
                health: QuotaHealth::Muted,
                ..Default::default()
            });
            target.channels.last_mut().unwrap()
        };
        let standalone = card
            .windows
            .is_empty()
            .then_some(card.effective_availability_pct)
            .flatten();
        card.windows.retain(|w| w.id != "local-budget");
        if let Some(limit) = &provider.monthly_budget_limit {
            let remaining = provider
                .budget_percent_used
                .map(|n| 100u8.saturating_sub(n));
            let spent = provider.estimated_spend_usd.as_deref().unwrap_or("—");
            card.windows.push(QuotaWindowItem {
                id: "local-budget".into(),
                label: format!("月度预算   ${spent} / ${limit}"),
                remaining_pct: remaining,
                health: QuotaHealth::from_remaining_pct(remaining),
                ..Default::default()
            });
        }
        card.effective_availability_pct = card
            .windows
            .iter()
            .filter_map(|w| w.remaining_pct)
            .chain(standalone)
            .min();
        card.health = QuotaHealth::from_remaining_pct(card.effective_availability_pct);
        card.summary_line = match (
            &card.balance_display,
            card.windows.is_empty(),
            card.freshness.as_str(),
        ) {
            (Some(money), _, _) => money.clone(),
            (_, _, "stale") => "上次获取的额度，刷新后可查看最新结果".into(),
            (_, true, "unavailable") => "官方额度暂不可用".into(),
            (_, true, _) => "暂无官方额度或月度预算".into(),
            _ => "剩余额度".into(),
        };
    }
    sort_quota_channels(&mut target.channels);
}

// An incomplete reply cannot invalidate an already displayed reading.
// Match both provider and account. Never carry numbers to another channel.
fn merge_card(target: &mut UnifiedUsageState, card: QuotaChannelCard) {
    if let Some(old) = target
        .channels
        .iter_mut()
        .find(|c| c.id == card.id && c.runtime_kind == card.runtime_kind)
    {
        if old.channel_id == card.channel_id && old.has_reading() && !card.has_reading() {
            old.freshness = "stale".into();
            old.summary_line = "上次读取的额度".into();
            return;
        }
        *old = card;
    } else {
        target.channels.push(card)
    }
}

pub fn add_official_cards(
    target: &mut UnifiedUsageState,
    raw: &Value,
    provider: Option<&super::LlmProviderRecord>,
) {
    let mut incoming = UnifiedUsageState::default();
    merge_usage_snapshot(&mut incoming, Some(raw), None, None);
    for mut card in incoming.channels {
        if card.runtime_kind != "peer" {
            let key = peer_core_rpc::canonical_runtime(&card.channel_id).to_owned();
            card.runtime_kind = key.clone();
            if key != "claude_code" {
                card.channel_id = key;
            }
            card.id = format!("runtime/{}", card.channel_id);
            card.name = match card.channel_id.as_str() {
                "codex" => "Codex",
                "claude-code" | "claude_code" => "Claude Code",
                "antigravity" => "Antigravity",
                "cursor" => "Cursor",
                "opencode" => "OpenCode",
                "pi" => "Pi",
                "omp" => "OMP",
                _ => &card.name,
            }
            .to_owned();
            card.summary_line = match card.freshness.as_str() {
                "unavailable" => "额度暂不可用，请检查登录状态",
                "stale" => "上次读取的额度",
                _ => "剩余额度",
            }
            .into();
        }
        if let Some(p) = provider {
            card.id = p.group_id.clone();
            card.name = p.name.clone();
        }
        merge_card(target, card);
    }
}

/// Only a completed runtime probe may retire a previous runtime card.
/// An enabled engine without a quota projection is explicitly unavailable.
pub(crate) fn apply_runtime_quotas(
    target: &mut UnifiedUsageState,
    raw: &Value,
    instances: &[Value],
) {
    let mut update = UnifiedUsageState::default();
    add_official_cards(&mut update, raw, None);
    for instance in instances.iter().filter(|v| v["enabled"] != false) {
        let channel = match instance["acpProductId"]
            .as_str()
            .or_else(|| instance["manifestId"].as_str())
        {
            Some(id)
                if matches!(
                    peer_core_rpc::canonical_runtime(id),
                    "antigravity" | "cursor" | "codex" | "opencode" | "pi" | "omp"
                ) =>
            {
                peer_core_rpc::canonical_runtime(id)
            }
            Some("claude_code" | "claude-code") => "claude-code",
            _ => continue,
        };
        if update.channels.iter().any(|c| {
            c.channel_id == channel
                || (channel == "codex" && c.channel_id == "openai" && !c.windows.is_empty())
        }) {
            continue;
        }
        add_official_cards(
            &mut update,
            &serde_json::json!({"quotaChannels":[{"channelId":channel,"sourceKind":"runtime","freshness":"unavailable","windows":[]}]}),
            None,
        );
    }
    // Only remove identities that a completed directory probe actually retired.
    if raw["refreshInProgress"] != true && raw["quotaChannels"].is_array() {
        target.channels.retain(|c| {
            c.runtime_kind == "peer" || update.channels.iter().any(|new| new.id == c.id)
        });
    }
    for card in update.channels {
        merge_card(target, card);
    }
    sort_quota_channels(&mut target.channels);
}

fn vendor_amounts(ch: &Value) -> Option<String> {
    let mut labels = Vec::new();
    for (key, title) in [("balances", "余额"), ("spend", "已用")] {
        for entry in ch[key].as_array().into_iter().flatten() {
            let n = &entry["total"];
            if n.is_number() || n.is_string() {
                labels.push(format!(
                    "{} {} {}",
                    title,
                    entry["currency"].as_str().unwrap_or(""),
                    n.as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| n.to_string())
                ));
            }
        }
    }
    (!labels.is_empty()).then(|| labels.join(" · "))
}

impl UnifiedUsageState {
    pub fn period(&self, days: usize, engine: &str) -> Self {
        let mut result = self.clone();
        result
            .channels
            .retain(|c| engine == "all" || c.runtime_kind == engine || c.channel_id == engine);
        let start = self
            .daily_points
            .iter()
            .map(|p| p.date.as_str())
            .max()
            .and_then(|s| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
            .map(|d| (d - chrono::Duration::days(days as i64 - 1)).to_string());
        result.daily_points.retain(|p| {
            (engine == "all" || p.runtime_kind == engine)
                && start.as_ref().is_none_or(|d| &p.date >= d)
        });
        result
            .heatmap
            .retain(|p| result.daily_points.iter().any(|point| point.date == p.date));
        let points = &result.daily_points;
        result.total_tokens = points.iter().map(|p| p.total_tokens).sum();
        result.priced = points.iter().all(|p| p.priced || p.calls == 0);
        result.total_cost = NativeCosts::default();
        for p in points {
            for (code, cents) in &p.cost.0 {
                let entry = result.total_cost.0.entry(code.clone()).or_default();
                *entry = entry.saturating_add(*cents);
            }
        }
        result.total_calls = points.iter().map(|p| p.calls).sum();
        let read: u64 = points.iter().map(|p| p.cache_read_tokens).sum();
        let input: u64 = points.iter().map(|p| p.input_tokens).sum();
        result.cache_hit_rate_pct = read
            .saturating_mul(100)
            .checked_div(input + read)
            .unwrap_or_default() as u8;
        result
    }
}

#[test]
fn official_windows_are_scoped_and_budgets_survive_refresh() {
    let mut usage = UnifiedUsageState::default();
    let provider = super::LlmProviderRecord {
        group_id: "glm-account".into(),
        channel_id: "glm".into(),
        monthly_budget_limit: Some("50".into()),
        budget_percent_used: Some(40),
        ..Default::default()
    };
    let raw = serde_json::json!({"quotaChannels":[{"channelId":"glm","sourceKind":"provider","windows":[{"id":"5h","remainingPercent":22},{"id":"week","remainingPercent":50}]}]});
    add_official_cards(&mut usage, &raw, Some(&provider));
    reconcile_budget_cards(&mut usage, &[provider]);
    assert_eq!(usage.channels[0].windows.len(), 3);
    assert_eq!(usage.channels[0].effective_availability_pct, Some(22));
    add_official_cards(
        &mut usage,
        &serde_json::json!({"quotaChannels":[{"channelId":"claude-code","sourceKind":"runtime","windows":[{"id":"weekly","remainingPercent":27}]}]}),
        None,
    );
    assert_eq!(
        usage.period(7, "claude_code").channels[0].windows[0].remaining_pct,
        Some(27)
    );
}

#[test]
fn cold_runtime_probe_survives_late_ledger_and_provider_responses() {
    use serde_json::json;
    let mut state = UnifiedUsageState::default();
    let configured = [
        json!({"manifestId":"cursor"}),
        json!({"manifestId":"claude_code","enabled":false}),
    ];
    apply_runtime_quotas(
        &mut state,
        &json!({"quotaChannels":[
            {"channelId":"antigravity","sourceKind":"runtime","windows":[{"remainingPercent":41}]},
            {"channelId":"codex","sourceKind":"runtime","windows":[{"remainingPercent":63}]}
        ]}),
        &configured,
    );
    let provider = super::LlmProviderRecord {
        group_id: "one".into(),
        channel_id: "glm".into(),
        ..Default::default()
    };
    reconcile_budget_cards(&mut state, &[provider]);
    merge_usage_snapshot(
        &mut state,
        Some(&json!({"quotaChannels":[]})),
        None,
        Some(&json!({"days":[{"date":"2026-12-21","requestCount":7}]})),
    );
    assert_eq!(state.channels.len(), 4);
    assert_eq!(
        state.period(7, "codex").channels[0].effective_availability_pct,
        Some(63)
    );
    assert_eq!(
        state.period(7, "antigravity").channels[0].name,
        "Antigravity"
    );
    assert_eq!(
        state.period(7, "cursor").channels[0].freshness,
        "unavailable"
    );
    let mut q = activity::ActivityQuery {
        window: Some("7d"),
        ..Default::default()
    };
    assert_eq!(
        activity::project(&state, &json!({}), &q, "byChannel").total_calls,
        7
    );
    q.engine = Some("codex".into());
    assert_eq!(
        activity::project(&state, &json!({}), &q, "byChannel").total_calls,
        0
    );
}

#[test]
fn warm_runtime_reading_survives_empty_probe_until_fresh_or_disabled() {
    use serde_json::json;
    let mut state = UnifiedUsageState::default();
    let configured = [json!({"manifestId":"cursor"})];
    let quota = |pct: u8| json!({"quotaChannels":[{"channelId":"cursor","sourceKind":"runtime","windows":[{"id":"weekly","remainingPercent":pct}]}]});
    apply_runtime_quotas(&mut state, &quota(41), &configured);
    state.quota_loading = true;
    apply_runtime_quotas(&mut state, &json!({"quotaChannels":[]}), &configured);
    assert_eq!(state.channels[0].windows[0].remaining_pct, Some(41));
    assert_eq!(state.channels[0].freshness, "stale");
    apply_runtime_quotas(&mut state, &quota(72), &configured);
    assert_eq!(state.channels[0].windows[0].remaining_pct, Some(72));
    apply_runtime_quotas(&mut state, &json!({"quotaChannels":[]}), &[]);
    assert!(state.channels.is_empty());
}

pub(crate) fn window_label(label: &str, zh: bool) -> String {
    if !zh {
        return label.into();
    }
    let normalized = label.trim().to_ascii_lowercase().replace([' ', '-'], "_");
    let key = normalized.strip_prefix("credit_").unwrap_or(&normalized);
    match key {
        "5h" | "5_hour" | "5_hours" | "five_hour" | "five_hours" | "5hr" => "5 小时",
        "weekly" | "week" | "7d" | "seven_day" | "7_days" => "每周",
        "monthly" | "month" | "30d" | "30_days" => "每月",
        "daily" | "day" | "1d" | "24h" => "每日",
        "hourly" | "hour" | "1h" => "每小时",
        "rolling" | "window" => "当前周期",
        "primary" => "主要额度",
        "secondary" => "其他额度",
        _ if label.is_ascii() && label.contains('_') => "额度周期",
        _ => label,
    }
    .to_owned()
}
#[test]
fn localized_windows() {
    for key in ["credit_5h", "5h", "five_hour"] {
        assert_eq!(window_label(key, true), "5 小时")
    }
    for key in ["credit_weekly", "weekly", "7d"] {
        assert_eq!(window_label(key, true), "每周")
    }
    assert_eq!(window_label("daily", true), "每日");
    assert_eq!(window_label("30d", true), "每月");
}

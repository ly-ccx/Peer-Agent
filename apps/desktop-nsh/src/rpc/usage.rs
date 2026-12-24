//! Typed Wave 4 four-layer unified usage, multi-window quota cards (Codex single-window
//! independent reset, GLM 5h+weekly dual dimensions, Grok weekly cycle), daily cost/token
//! activity series, attribution, heatmap, and ADR 153 original-currency totals.

#![forbid(unsafe_code)]

pub mod activity;
use peer_contract::wire::{Channel, DailyUsage, Money, UsageRow, UsageSnapshot, UsageStats};
use serde::{Deserialize, Serialize};
use serde_json::Number;
use std::collections::BTreeMap;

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
    pub total_tokens: u64,
    pub cost: NativeCosts,
    pub priced: bool,
}

/// ADR 153. Keep charged amounts in their original currencies. Legacy USD
/// fields are a fallback only when Core did not send per-currency amounts.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NativeCosts(pub BTreeMap<String, u64>);

pub(super) fn money_f64(m: &Money) -> Option<f64> {
    match m {
        Money::Other(_) => None,
        Money::Decimal(s) => s.parse::<f64>().ok(),
        Money::Numeric(n) => n.as_f64(),
    }
    .filter(|v| v.is_finite())
}

fn money_text(m: &Money) -> String {
    match m {
        Money::Other(_) => String::new(),
        Money::Decimal(s) => s.clone(),
        Money::Numeric(n) => n.to_string(),
    }
}

impl NativeCosts {
    pub fn usd(cents: u64) -> Self {
        Self([("USD".into(), cents)].into())
    }

    pub(super) fn from_map(
        costs: Option<&BTreeMap<String, Money>>,
        missing_prices: Option<u64>,
        fallback_usd: Option<u64>,
    ) -> Self {
        let mut items = BTreeMap::new();
        if let Some(costs) = costs.filter(|m| !m.is_empty()) {
            for (code, v) in costs {
                if code.len() == 3
                    && code.bytes().all(|c| c.is_ascii_uppercase())
                    && let Some(price) = money_f64(v).filter(|v| {
                        *v >= 0. && (*v != 0. || missing_prices.unwrap_or_default() == 0)
                    })
                {
                    items.insert(code.clone(), (price * 100.).round() as u64);
                }
            }
            return Self(items);
        }
        fallback_usd.map(Self::usd).unwrap_or_default()
    }

    fn read_row(row: &UsageRow) -> Self {
        Self::from_map(
            row.cost_by_currency.as_ref(),
            row.missing_prices,
            activity::amount_row(row),
        )
    }

    pub fn merge_from(&mut self, other: &Self) {
        for (code, cents) in &other.0 {
            *self.0.entry(code.clone()).or_default() += *cents;
        }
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

pub(super) fn count(num: Option<&Number>) -> Option<u64> {
    let n = num?;
    n.as_u64()
        .or_else(|| n.as_f64().filter(|v| *v >= 0.0).map(|v| v.round() as u64))
}

fn normalized_usage(row: &UsageRow) -> peer_contract::NormalizedTokenUsage {
    use peer_contract::{AccountingMode, NormalizedTokenUsage};
    let accounting_mode = row
        .accounting_mode
        .unwrap_or(if row.cached_input_tokens.is_some() {
            AccountingMode::IncludesCache
        } else {
            AccountingMode::ExcludesCache
        });
    NormalizedTokenUsage {
        input_tokens: count(row.input_tokens.as_ref()),
        output_tokens: count(row.output_tokens.as_ref()),
        cache_write_tokens: count(row.cache_write_tokens.as_ref()),
        cache_read_tokens: count(
            row.cache_read_tokens
                .as_ref()
                .or(row.cached_read_tokens.as_ref())
                .or(row.cached_input_tokens.as_ref()),
        ),
        accounting_mode,
    }
}

fn total_tokens(row: &UsageRow) -> Option<u64> {
    count(row.total_tokens.as_ref().or(row.tokens.as_ref()))
}

fn calls(row: &UsageRow) -> Option<u32> {
    count(
        row.request_count
            .as_ref()
            .or(row.provider_request_count.as_ref())
            .or(row.total_calls.as_ref())
            .or(row.calls.as_ref())
            .or(row.conversation_count.as_ref()),
    )
    .map(|n| u32::try_from(n).unwrap_or(u32::MAX))
}

fn vendor_amounts(ch: &Channel) -> Option<String> {
    let mut labels = Vec::new();
    for (entries, title) in [(&ch.balances, "余额"), (&ch.spend, "已用")] {
        for entry in entries.iter().flatten() {
            if let Some(n) = &entry.total {
                labels.push(format!(
                    "{} {} {}",
                    title,
                    entry.currency.as_deref().unwrap_or(""),
                    money_text(n)
                ));
            }
        }
    }
    (!labels.is_empty()).then(|| labels.join(" · "))
}

pub fn merge_usage_snapshot(
    target: &mut UnifiedUsageState,
    snapshot_val: Option<&UsageSnapshot>,
    stats_val: Option<&UsageStats>,
    daily_val: Option<&DailyUsage>,
) {
    if let Some(stats) = stats_val
        && let Some(totals) = &stats.totals
    {
        if let Some(t) = total_tokens(totals) {
            target.total_tokens = t;
        }
        if let Some(n) = calls(totals) {
            target.total_calls = n;
        }
        target.total_cost = NativeCosts::read_row(totals);
        target.priced = !target.total_cost.0.is_empty();
        let usage = normalized_usage(totals);
        target.cache_hit_rate_pct = usage
            .cache_read_tokens
            .zip(usage.uncached_input())
            .and_then(|(cached, input)| {
                (u128::from(cached) * 100)
                    .checked_div(u128::from(input) + u128::from(cached))
                    .map(|v| v as u8)
            })
            .unwrap_or_default();
        if let Some(by_model) = &stats.by_model {
            let total_denom = target.total_tokens.max(1);
            target.attribution = by_model
                .iter()
                .filter_map(|row| {
                    let label = row
                        .model
                        .as_deref()
                        .or(row.label.as_deref())?
                        .trim()
                        .to_owned();
                    if label.is_empty() {
                        return None;
                    }
                    let tokens = total_tokens(row).unwrap_or_default();
                    let cost = NativeCosts::read_row(row);
                    Some(UsageAttributionRow {
                        label,
                        sub_label: row
                            .provider_name
                            .clone()
                            .or_else(|| row.provider.clone())
                            .or_else(|| row.channel_id.clone())
                            .unwrap_or_default(),
                        tokens,
                        priced: !cost.0.is_empty(),
                        cost,
                        share_pct: (tokens.saturating_mul(100) / total_denom).min(100) as u8,
                    })
                })
                .collect();
        }
    }

    if let Some(snap) = snapshot_val
        && let Some(channels) = snap.quota_channels.as_ref().or_else(|| {
            snap.l2
                .as_ref()
                .and_then(|l| match l {
                    peer_contract::wire::LocalUsage::Other(_) => None,
                    peer_contract::wire::LocalUsage::Legacy(q) => q.channels.as_ref(),
                    peer_contract::wire::LocalUsage::Layers(_) => None,
                })
                .or_else(|| snap.quota.as_ref().and_then(|q| q.channels.as_ref()))
        })
    {
        let mut parsed = Vec::new();
        for ch in channels {
            let id = ch
                .id
                .clone()
                .or_else(|| ch.channel_id.clone())
                .unwrap_or_else(|| "channel".into());
            let name = ch
                .display_name
                .clone()
                .or_else(|| ch.name.clone())
                .or_else(|| ch.channel_name.clone())
                .unwrap_or_else(|| id.clone());
            let mut windows: Vec<QuotaWindowItem> = ch
                .windows
                .as_deref()
                .unwrap_or_default()
                .iter()
                .map(|w| {
                    let rem = count(w.remaining_pct.as_ref().or(w.remaining_percent.as_ref()))
                        .map(|n| n.min(100) as u8)
                        .or_else(|| {
                            count(w.used_percent.as_ref())
                                .map(|u| 100u8.saturating_sub(u.min(100) as u8))
                        });
                    let reset_at_iso = w.resets_at.clone().or_else(|| w.reset_at.clone());
                    QuotaWindowItem {
                        id: w.id.clone().unwrap_or_else(|| "window".into()),
                        label: w
                            .label
                            .clone()
                            .or_else(|| w.id.clone())
                            .or_else(|| w.window.clone())
                            .unwrap_or_else(|| "窗口".into()),
                        window_kind: w
                            .kind
                            .clone()
                            .or_else(|| w.window.clone())
                            .unwrap_or_else(|| "rolling".into()),
                        remaining_pct: rem,
                        reset_countdown: w
                            .reset_countdown
                            .clone()
                            .or_else(|| reset_at_iso.clone())
                            .map(|s| crate::local_time::date_time(&s))
                            .unwrap_or_default(),
                        reset_at_iso,
                        detail_note: w.detail.clone().or_else(|| w.note.clone()),
                        health: QuotaHealth::from_remaining_pct(rem),
                        is_bottleneck: false,
                    }
                })
                .collect();
            let min_rem = windows
                .iter()
                .filter_map(|w| w.remaining_pct)
                .min()
                .or_else(|| {
                    count(ch.effective_availability_percent.as_ref()).map(|n| n.min(100) as u8)
                });
            if let Some(n) = min_rem
                && let Some(w) = windows.iter_mut().find(|w| w.remaining_pct == Some(n))
            {
                w.is_bottleneck = true;
            }
            let runtime_kind = ch
                .runtime
                .as_deref()
                .or(ch.runtime_kind.as_deref())
                .or_else(|| {
                    ch.channel_id
                        .as_deref()
                        .filter(|_| ch.source_kind.as_deref() == Some("runtime"))
                })
                .unwrap_or("peer")
                .replace("claude-code", "claude_code");
            parsed.push(QuotaChannelCard {
                id: id.clone(),
                name,
                channel_id: ch.channel_id.clone().unwrap_or(id),
                runtime_kind,
                plan_tier: ch.plan_tier.clone(),
                freshness: ch.freshness.clone().unwrap_or_else(|| "fresh".into()),
                effective_availability_pct: min_rem,
                balance_display: ch.balance_display.clone().or_else(|| vendor_amounts(ch)),
                currency: ch.currency.clone().unwrap_or_else(|| "USD".into()),
                health: QuotaHealth::from_remaining_pct(min_rem),
                summary_line: ch.summary.clone().unwrap_or_default(),
                windows,
            });
        }
        sort_quota_channels(&mut parsed);
        for card in parsed {
            merge_card(target, card);
        }
        sort_quota_channels(&mut target.channels);
    }

    if let Some(daily) = daily_val
        && let Some(arr) = match daily {
            DailyUsage::Other(_) => None,
            DailyUsage::Rows(rows) => Some(rows.as_slice()),
            DailyUsage::Window(win) => win.days.as_deref().or(win.items.as_deref()),
        }
    {
        let points: Vec<DailyActivityPoint> = arr
            .iter()
            .filter_map(|d| {
                let date = d.date.clone().or_else(|| d.period.clone())?;
                let short_label = date.get(5..).unwrap_or(&date).to_owned();
                let usage = normalized_usage(d);
                let cost = NativeCosts::read_row(d);
                Some(DailyActivityPoint {
                    date,
                    short_label,
                    total_tokens: total_tokens(d).unwrap_or_default(),
                    input_tokens: usage.input_tokens.unwrap_or_default(),
                    output_tokens: usage.output_tokens.unwrap_or_default(),
                    cache_read_tokens: usage.cache_read_tokens.unwrap_or_default(),
                    priced: !cost.0.is_empty(),
                    cost,
                    calls: calls(d).unwrap_or_default(),
                    runtime_kind: d.runtime.clone().unwrap_or_else(|| "peer".into()),
                })
            })
            .collect();
        let max_metric = points
            .iter()
            .map(|p| p.total_tokens.max(u64::from(p.calls)))
            .max()
            .unwrap_or(1)
            .max(1);
        let log_max = (max_metric as f64 + 1.0).ln().max(1e-6);
        target.heatmap = points
            .iter()
            .map(|p| {
                let raw = p.total_tokens.max(u64::from(p.calls));
                let level = if raw == 0 {
                    0
                } else {
                    let ratio = ((raw as f64 + 1.0).ln() / log_max).clamp(0.0, 1.0);
                    if ratio <= 0.25 {
                        1
                    } else if ratio <= 0.52 {
                        2
                    } else if ratio <= 0.78 {
                        3
                    } else {
                        4
                    }
                };
                UsageHeatmapCell {
                    date: p.date.clone(),
                    level,
                    calls: p.calls,
                    total_tokens: p.total_tokens,
                    cost: p.cost.clone(),
                    priced: p.priced,
                }
            })
            .collect();
        if target.total_calls == 0 {
            target.total_calls = points.iter().map(|p| p.calls).fold(0, u32::saturating_add);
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
        target.channels.push(card);
    }
}

pub fn add_official_cards(
    target: &mut UnifiedUsageState,
    raw: &UsageSnapshot,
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
    raw: &UsageSnapshot,
    instances: &[peer_contract::wire::Instance],
) {
    let mut update = UnifiedUsageState::default();
    add_official_cards(&mut update, raw, None);
    for instance in instances.iter().filter(|v| v.enabled != Some(false)) {
        let channel = match instance
            .acp_product_id
            .as_deref()
            .or(instance.manifest_id.as_deref())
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
        let unavailable = UsageSnapshot {
            quota_channels: Some(vec![Channel {
                id: None,
                channel_id: Some(channel.into()),
                source_kind: Some("runtime".into()),
                display_name: None,
                name: None,
                channel_name: None,
                runtime: None,
                runtime_kind: None,
                plan_tier: None,
                freshness: Some("unavailable".into()),
                balance_display: None,
                balances: None,
                spend: None,
                currency: None,
                summary: None,
                windows: Some(Vec::new()),
                effective_availability_percent: None,
            }]),
            ..Default::default()
        };
        add_official_cards(&mut update, &unavailable, None);
    }
    if raw.refresh_in_progress != Some(true) && raw.quota_channels.is_some() {
        target.channels.retain(|c| {
            c.runtime_kind == "peer" || update.channels.iter().any(|new| new.id == c.id)
        });
    }
    for card in update.channels {
        merge_card(target, card);
    }
    sort_quota_channels(&mut target.channels);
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn original_currency_totals() {
        for (v, expected) in [
            (json!({"USD":12.4}), "$12.40"),
            (json!({"CNY":18.5}), "¥18.50"),
            (json!({"USD":12.4,"CNY":18.5}), "$12.40 + ¥18.50"),
        ] {
            let row: UsageRow =
                serde_json::from_value(json!({"costByCurrency":v,"estimatedCostUsd":12.4}))
                    .unwrap();
            assert_eq!(NativeCosts::read_row(&row).label(), expected);
        }
        assert_eq!(NativeCosts::default().label(), "—");
    }

    #[test]
    fn official_windows_are_scoped_and_budgets_survive_refresh() {
        let mut usage = UnifiedUsageState::default();
        let provider = super::super::LlmProviderRecord {
            group_id: "glm-account".into(),
            channel_id: "glm".into(),
            monthly_budget_limit: Some("50".into()),
            budget_percent_used: Some(40),
            ..Default::default()
        };
        let raw: UsageSnapshot = serde_json::from_value(json!({"quotaChannels":[{"channelId":"glm","sourceKind":"provider","windows":[{"id":"5h","remainingPercent":22},{"id":"week","remainingPercent":50}]}]})).unwrap();
        add_official_cards(&mut usage, &raw, Some(&provider));
        reconcile_budget_cards(&mut usage, &[provider]);
        assert_eq!(usage.channels[0].windows.len(), 3);
        assert_eq!(usage.channels[0].effective_availability_pct, Some(22));
        let claude: UsageSnapshot = serde_json::from_value(json!({"quotaChannels":[{"channelId":"claude-code","sourceKind":"runtime","windows":[{"id":"weekly","remainingPercent":27}]}]})).unwrap();
        add_official_cards(&mut usage, &claude, None);
        assert_eq!(
            usage.period(7, "claude_code").channels[0].windows[0].remaining_pct,
            Some(27)
        );
    }

    #[test]
    fn cold_runtime_probe_survives_late_ledger_and_provider_responses() {
        let mut state = UnifiedUsageState::default();
        let configured: Vec<peer_contract::wire::Instance> = serde_json::from_value(json!([
            {"manifestId":"cursor"},
            {"manifestId":"claude_code","enabled":false}
        ]))
        .unwrap();
        let raw: UsageSnapshot = serde_json::from_value(json!({"quotaChannels":[
            {"channelId":"antigravity","sourceKind":"runtime","windows":[{"remainingPercent":41}]},
            {"channelId":"codex","sourceKind":"runtime","windows":[{"remainingPercent":63}]}
        ]}))
        .unwrap();
        apply_runtime_quotas(&mut state, &raw, &configured);
        let provider = super::super::LlmProviderRecord {
            group_id: "one".into(),
            channel_id: "glm".into(),
            ..Default::default()
        };
        reconcile_budget_cards(&mut state, &[provider]);
        let empty_snap: UsageSnapshot =
            serde_json::from_value(json!({"quotaChannels":[]})).unwrap();
        let daily: DailyUsage =
            serde_json::from_value(json!({"days":[{"date":"2026-12-21","requestCount":7}]}))
                .unwrap();
        merge_usage_snapshot(&mut state, Some(&empty_snap), None, Some(&daily));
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
            activity::project(&state, &UsageSnapshot::default(), &q, "byChannel").total_calls,
            7
        );
        q.engine = Some("codex".into());
        assert_eq!(
            activity::project(&state, &UsageSnapshot::default(), &q, "byChannel").total_calls,
            0
        );
    }

    #[test]
    fn warm_runtime_reading_survives_empty_probe_until_fresh_or_disabled() {
        let mut state = UnifiedUsageState::default();
        let configured: Vec<peer_contract::wire::Instance> =
            serde_json::from_value(json!([{"manifestId":"cursor"}])).unwrap();
        let quota = |pct: u8| -> UsageSnapshot {
            serde_json::from_value(json!({"quotaChannels":[{"channelId":"cursor","sourceKind":"runtime","windows":[{"id":"weekly","remainingPercent":pct}]}]})).unwrap()
        };
        let empty: UsageSnapshot = serde_json::from_value(json!({"quotaChannels":[]})).unwrap();
        apply_runtime_quotas(&mut state, &quota(41), &configured);
        state.quota_loading = true;
        apply_runtime_quotas(&mut state, &empty, &configured);
        assert_eq!(state.channels[0].windows[0].remaining_pct, Some(41));
        assert_eq!(state.channels[0].freshness, "stale");
        apply_runtime_quotas(&mut state, &quota(72), &configured);
        assert_eq!(state.channels[0].windows[0].remaining_pct, Some(72));
        apply_runtime_quotas(&mut state, &empty, &[]);
        assert!(state.channels.is_empty());
    }

    #[test]
    fn localized_windows() {
        for key in ["credit_5h", "5h", "five_hour"] {
            assert_eq!(window_label(key, true), "5 小时");
        }
        for key in ["credit_weekly", "weekly", "7d"] {
            assert_eq!(window_label(key, true), "每周");
        }
        assert_eq!(window_label("daily", true), "每日");
        assert_eq!(window_label("30d", true), "每月");
    }
}

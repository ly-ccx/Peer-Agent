//! One projection for provider and runtime quota cards.
//! Callers pass used or remaining once. `remainingPercent` is always
//! `clamp(100 - usedPercent)` and must not be subtracted again.

use serde_json::{Map, Value, json};

pub(crate) fn plan_tier(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 48
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '+' | '-' | '_'))
    {
        return None;
    }
    let titled = trimmed
        .split([' ', '+', '-', '_'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => {
                    first.to_ascii_uppercase().to_string() + &chars.as_str().to_ascii_lowercase()
                }
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    (!titled.is_empty()).then_some(titled)
}

pub(crate) fn clamp_percent(value: f64) -> Option<f64> {
    value.is_finite().then_some(value.clamp(0.0, 100.0))
}

pub(crate) fn percent_value(value: &Value) -> Option<f64> {
    let number = match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }?;
    clamp_percent(number)
}

pub(crate) fn remaining_from_used(used: f64) -> f64 {
    (100.0 - used).clamp(0.0, 100.0)
}

pub(crate) struct WindowDraft {
    pub id: String,
    pub kind: &'static str,
    pub label: Option<String>,
    pub used_percent: Option<f64>,
    pub remaining_percent: Option<f64>,
    pub resets_at: Option<String>,
    pub available: bool,
    pub unit: Option<String>,
    pub used: Option<u64>,
    pub limit: Option<u64>,
    pub remaining: Option<u64>,
}

impl WindowDraft {
    #[cfg(test)]
    pub(crate) fn percent(
        id: impl Into<String>,
        kind: &'static str,
        used_percent: Option<f64>,
        resets_at: Option<String>,
    ) -> Self {
        Self {
            id: id.into(),
            kind,
            label: None,
            used_percent,
            remaining_percent: None,
            resets_at,
            available: true,
            unit: Some("percent".into()),
            used: None,
            limit: None,
            remaining: None,
        }
    }
}

pub(crate) fn window_value(draft: WindowDraft) -> Value {
    let (used_percent, remaining_percent) = if draft.available {
        if let Some(used) = draft.used_percent.and_then(clamp_percent) {
            (Some(used), Some(remaining_from_used(used)))
        } else if let Some(remaining) = draft.remaining_percent.and_then(clamp_percent) {
            let used = remaining_from_used(remaining);
            (Some(used), Some(remaining_from_used(used)))
        } else {
            (None, None)
        }
    } else {
        (None, None)
    };
    let mut fields = Map::new();
    fields.insert("id".into(), json!(draft.id));
    fields.insert("window".into(), json!(draft.id));
    fields.insert("kind".into(), json!(draft.kind));
    fields.insert("available".into(), json!(draft.available));
    if let Some(label) = draft.label {
        fields.insert("label".into(), json!(label));
    }
    if let Some(used) = used_percent {
        fields.insert("usedPercent".into(), json!(used));
    }
    if let Some(remaining) = remaining_percent {
        fields.insert("remainingPercent".into(), json!(remaining));
    }
    if let Some(reset) = draft.resets_at {
        fields.insert("resetsAt".into(), json!(reset));
        fields.insert("reset".into(), json!(reset));
    }
    if let Some(unit) = draft.unit {
        fields.insert("unit".into(), json!(unit));
    }
    if let Some(used) = draft.used {
        fields.insert("used".into(), json!(used));
    }
    if let Some(limit) = draft.limit {
        fields.insert("limit".into(), json!(limit));
    }
    if let Some(remaining) = draft.remaining {
        fields.insert("remaining".into(), json!(remaining));
    }
    Value::Object(fields)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn channel_card(
    channel_id: &str,
    source_kind: &str,
    plan_tier: Option<String>,
    freshness: &str,
    refresh_failure: Option<String>,
    account_key: Option<String>,
    windows: Vec<Value>,
    balances: Vec<Value>,
    spend: Vec<Value>,
) -> Value {
    let mut fields = Map::new();
    fields.insert("channelId".into(), json!(channel_id));
    fields.insert("sourceKind".into(), json!(source_kind));
    fields.insert("freshness".into(), json!(freshness));
    fields.insert("windows".into(), json!(windows));
    if let Some(plan) = plan_tier {
        fields.insert("planTier".into(), json!(plan));
    }
    if let Some(failure) = refresh_failure.filter(|reason| !reason.is_empty() && reason != "null") {
        fields.insert("refreshFailure".into(), json!(failure));
    }
    if let Some(account) = account_key.filter(|value| !value.is_empty()) {
        fields.insert("accountKey".into(), json!(account));
    }
    if !balances.is_empty() {
        fields.insert("balances".into(), json!(balances));
    }
    if !spend.is_empty() {
        fields.insert("spend".into(), json!(spend));
    }
    Value::Object(fields)
}

pub(crate) fn copy_credits(card: &mut Value, credits: &Value) {
    if !credits.is_object() {
        return;
    }
    if let Some(fields) = card.as_object_mut() {
        fields
            .entry("credits".to_owned())
            .or_insert_with(|| credits.clone());
    }
}

fn score(card: &Value) -> i32 {
    let mut score = match card["freshness"].as_str() {
        Some("fresh") => 3,
        Some("stale") => 1,
        _ => 0,
    };
    if card["planTier"].as_str().is_some() {
        score += 10;
    }
    if let Some(windows) = card["windows"].as_array() {
        for window in windows {
            if window["available"] != false && window["remainingPercent"].is_number() {
                score += 2;
            }
            if window["resetsAt"].as_str().is_some() {
                score += 1;
            }
        }
    }
    score
}

fn same_subscription(left: &Value, right: &Value) -> bool {
    let channels = [
        left["channelId"].as_str().unwrap_or(""),
        right["channelId"].as_str().unwrap_or(""),
    ];
    let shared = matches!(
        (channels[0], channels[1]),
        ("openai" | "codex", "openai" | "codex")
    );
    shared
        && left["accountKey"].as_str().is_some()
        && left["accountKey"].as_str() == right["accountKey"].as_str()
}

/// Collapse the same ChatGPT/Codex account into the more complete card, then
/// collapse repeated channel ids. `accountKey` never leaves this function.
pub(crate) fn dedup_channels(cards: Vec<Value>) -> Vec<Value> {
    let mut kept: Vec<Value> = Vec::new();
    for card in cards {
        if let Some(existing) = kept
            .iter_mut()
            .find(|existing| same_subscription(existing, &card))
        {
            keep_richer(existing, card);
            continue;
        }
        if let Some(existing) = kept.iter_mut().find(|existing| {
            existing["channelId"].as_str().is_some()
                && existing["channelId"].as_str() == card["channelId"].as_str()
        }) {
            keep_richer(existing, card);
            continue;
        }
        kept.push(card);
    }
    for card in &mut kept {
        if let Some(fields) = card.as_object_mut() {
            fields.remove("accountKey");
        }
    }
    kept
}

fn keep_richer(existing: &mut Value, incoming: Value) {
    if score(&incoming) > score(existing) {
        let previous = std::mem::replace(existing, incoming);
        if let Some(credits) = previous.get("credits").cloned() {
            copy_credits(existing, &credits);
        }
    } else if let Some(credits) = incoming.get("credits") {
        copy_credits(existing, credits);
    }
}

pub(crate) fn static_kind(kind: &str) -> &'static str {
    match kind {
        "rolling_5h" => "rolling_5h",
        "daily" => "daily",
        "weekly" => "weekly",
        "monthly" => "monthly",
        "session" => "session",
        "model_pool" => "model_pool",
        "mcp" => "mcp",
        "key_limit" => "key_limit",
        "balance" => "balance",
        _ => "session",
    }
}

pub(crate) fn canonical_channel(channel: &str) -> &str {
    match channel {
        "opencode-go" | "opencode-go-openai" | "opencode-go-anthropic" => "opencode-go",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_tiers_are_title_case_and_reject_free_text() {
        assert_eq!(plan_tier("pro").as_deref(), Some("Pro"));
        assert_eq!(plan_tier("PLUS").as_deref(), Some("Plus"));
        assert_eq!(plan_tier("max").as_deref(), Some("Max"));
        assert_eq!(plan_tier("ultra").as_deref(), Some("Ultra"));
        assert_eq!(plan_tier("lite").as_deref(), Some("Lite"));
        assert!(plan_tier("not a plan!").is_none());
    }

    #[test]
    fn remaining_is_clamped_once_from_used() {
        let window = window_value(WindowDraft::percent("5h", "rolling_5h", Some(9.5), None));
        assert_eq!(window["usedPercent"], 9.5);
        assert_eq!(window["remainingPercent"], 90.5);
        let over = window_value(WindowDraft::percent("weekly", "weekly", Some(140.0), None));
        assert_eq!(over["usedPercent"], 100.0);
        assert_eq!(over["remainingPercent"], 0.0);
        let remaining = window_value(WindowDraft {
            remaining_percent: Some(64.0),
            ..WindowDraft::percent("weekly", "weekly", None, None)
        });
        assert_eq!(remaining["usedPercent"], 36.0);
        assert_eq!(remaining["remainingPercent"], 64.0);
    }

    #[test]
    fn codex_and_chatgpt_same_account_keep_the_richer_card() {
        let provider = channel_card(
            "openai",
            "provider",
            Some("Pro".into()),
            "fresh",
            None,
            Some("acct-1".into()),
            vec![window_value(WindowDraft::percent(
                "weekly",
                "weekly",
                Some(10.0),
                Some("2030-01-01T00:00:00Z".into()),
            ))],
            vec![],
            vec![],
        );
        let runtime = channel_card(
            "codex",
            "runtime",
            None,
            "fresh",
            None,
            Some("acct-1".into()),
            vec![window_value(WindowDraft::percent(
                "5h",
                "rolling_5h",
                Some(20.0),
                None,
            ))],
            vec![],
            vec![],
        );
        let cards = dedup_channels(vec![runtime, provider]);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0]["channelId"], "openai");
        assert_eq!(cards[0]["planTier"], "Pro");
        assert!(cards[0].get("accountKey").is_none());
        assert_eq!(cards[0]["windows"][0]["id"], "weekly");
    }
}

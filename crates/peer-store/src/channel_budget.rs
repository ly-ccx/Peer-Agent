//! Calendar-month projection of local request costs and user-approved baselines.
use crate::{ModelConfigStore, StoreError, usage_queries::read_usage_request_coverage};
use chrono::{DateTime, Datelike, NaiveDate, TimeZone, Utc};
use chrono_tz::Tz;
use peer_protocol::{
    BudgetAlert, BudgetCoverage, BudgetLimitSource, BudgetScope, BudgetSourceKind,
    ChannelBudgetView, ChannelLocalBudgetSnapshot, ChannelSpendAnchor, ChannelSpendBudgetConfig,
    SpendAnchorSource, Usd,
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    time::Duration,
};

type Result<T> = std::result::Result<T, StoreError>;

struct Month {
    zone: Tz,
    key: String,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
}

fn month_start(zone: Tz, year: i32, month: u32) -> Option<DateTime<Utc>> {
    let midnight = NaiveDate::from_ymd_opt(year, month, 1)?.and_hms_opt(0, 0, 0)?;
    // Choose the first valid instant on a skipped/repeated midnight.
    (0..=1440).find_map(|minute| {
        let at = midnight.checked_add_signed(chrono::Duration::minutes(minute))?;
        zone.from_local_datetime(&at).earliest().map(|v| v.to_utc())
    })
}

fn month(group: &Value, config: &ChannelSpendBudgetConfig, now: DateTime<Utc>) -> Result<Month> {
    let zone = match config.reset_timezone.as_deref() {
        Some(s) => s.parse().map_err(|_| StoreError::InvalidInput)?,
        None if group["channelId"] == "google-ai" => chrono_tz::America::Los_Angeles,
        None => iana_time_zone::get_timezone()
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(chrono_tz::UTC),
    };
    let local = now.with_timezone(&zone);
    let year = local.year();
    let m = local.month();
    if !(1..=9998).contains(&year) {
        return Err(StoreError::InvalidInput);
    }
    let start = month_start(zone, year, m).ok_or(StoreError::InvalidInput)?;
    let (next_y, next_m) = if m == 12 {
        (year + 1, 1)
    } else {
        (year, m + 1)
    };
    let end = month_start(zone, next_y, next_m).ok_or(StoreError::InvalidInput)?;
    Ok(Month {
        zone,
        key: format!("{year:04}-{m:02}"),
        start,
        end,
    })
}

fn utc(at: &str) -> Option<DateTime<Utc>> {
    if at.len() > 64 {
        return None;
    }
    Some(DateTime::parse_from_rfc3339(at).ok()?.to_utc())
}

fn valid_anchor(
    anchor: &ChannelSpendAnchor,
    m: &Month,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let at = utc(&anchor.captured_at_utc)?;
    (anchor.period_key == m.key
        && at >= m.start
        && at < m.end
        && at <= now
        && anchor.monthly_limit_usd.is_none_or(|v| v > Usd::ZERO)
        && anchor
            .project_label
            .as_deref()
            .is_none_or(|s| valid_label(s, 200)))
    .then_some(at)
}

fn valid_label(label: &str, max: usize) -> bool {
    !label.trim().is_empty() && label.len() <= max && !label.chars().any(char::is_control)
}

fn group<'a>(doc: &'a Value, id: &str) -> Result<&'a Value> {
    if !valid_label(id, 256) {
        return Err(StoreError::InvalidInput);
    }
    let mut found = doc["channels"]
        .as_array()
        .ok_or(StoreError::InvalidInput)?
        .iter()
        .filter(|c| c["id"] == id);
    let row = found.next().ok_or(StoreError::NotFound)?;
    if found.next().is_some() {
        return Err(StoreError::InvalidInput);
    }
    Ok(row)
}

fn config_of(group: &Value) -> Result<Option<ChannelSpendBudgetConfig>> {
    serde_json::from_value(group["spendBudget"].clone()).map_err(|_| StoreError::InvalidInput)
}

fn related_groups<'a>(doc: &'a Value, channel: &'a Value, shared: Option<&str>) -> Vec<&'a Value> {
    let Some(shared) = shared else {
        return vec![channel];
    };
    doc["channels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["spendBudget"]["sharedProjectKey"] == shared)
        .collect()
}

pub fn save_channel_budget(
    home: &Path,
    id: &str,
    revision: &str,
    mut budget: ChannelSpendBudgetConfig,
) -> Result<String> {
    let txn = ModelConfigStore::new(home).begin(Duration::from_secs(2), None)?;
    if txn.snapshot().source_revision != revision {
        return Err(StoreError::VersionChanged);
    }
    let mut doc = txn.snapshot().value.clone();
    let row = group(&doc, id)?;
    if row["authMethod"].as_str().is_some_and(|m| m != "api_key") {
        return Err(StoreError::InvalidInput);
    }
    let now = Utc::now();
    let m = month(row, &budget, now)?;
    if budget.monthly_limit_usd.is_some_and(|v| v <= Usd::ZERO)
        || budget
            .shared_project_key
            .as_deref()
            .is_some_and(|s| !valid_label(s, 128))
        || budget
            .warn_thresholds
            .is_some_and(|[a, b]| !(0.0 < a && a < b && b < 1.0))
    {
        return Err(StoreError::InvalidInput);
    }
    let old = config_of(row)?.unwrap_or_default();
    if let Some(anchor) = &mut budget.anchor {
        // A settings-only edit can preserve the saved old month's anchor.
        if old.anchor.as_ref() != Some(&*anchor)
            || old.reset_timezone != budget.reset_timezone
            || old.shared_project_key != budget.shared_project_key
        {
            let at = valid_anchor(anchor, &m, now).ok_or(StoreError::InvalidInput)?;
            anchor.captured_at_utc = at.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true);
        }
    }
    let related = related_groups(&doc, row, budget.shared_project_key.as_deref());
    for other in related.into_iter().filter(|other| other["id"] != id) {
        let other_config = config_of(other)?.ok_or(StoreError::InvalidInput)?;
        if month(other, &other_config, now)?.zone != m.zone
            || (budget
                .anchor
                .as_ref()
                .is_some_and(|a| valid_anchor(a, &m, now).is_some())
                && other_config
                    .anchor
                    .as_ref()
                    .is_some_and(|a| valid_anchor(a, &m, now).is_some()))
        {
            return Err(StoreError::InvalidInput);
        }
    }
    let target = doc["channels"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|r| r["id"] == id)
        .unwrap();
    target["spendBudget"] = json!(budget);
    Ok(txn.commit(revision, &doc, None)?.source_revision)
}

#[derive(Default)]
struct Spend {
    total: Usd,
    priced: u64,
    unknown: u64,
    has_gaps: bool,
}

impl Spend {
    fn observe(&mut self, claims: &Value, count: u64) -> Result<()> {
        if let Ok(cost) = serde_json::from_value::<Usd>(claims.clone()) {
            self.total = self
                .total
                .checked_add(cost)
                .ok_or(StoreError::InvalidInput)?;
            self.priced += count;
        } else {
            self.unknown += count;
        }
        Ok(())
    }

    fn coverage(&self) -> BudgetCoverage {
        match (self.unknown > 0 || self.has_gaps, self.priced > 0) {
            (false, _) => BudgetCoverage::Complete,
            (true, true) => BudgetCoverage::Partial,
            (true, false) => BudgetCoverage::None,
        }
    }
}

fn summarize(
    home: &Path,
    doc: &Value,
    group_ids: &HashSet<&str>,
    start: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<(Spend, bool)> {
    let log = read_usage_request_coverage(home);
    let mut spend = Spend {
        has_gaps: log.truncated || log.damaged,
        ..Spend::default()
    };
    let mut seen = HashSet::new();
    let model_groups: HashMap<&str, &str> = doc["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| Some((m["id"].as_str()?, m["groupId"].as_str()?)))
        .collect();
    let row_group = |row: &Value| {
        row["groupId"]
            .as_str()
            .or_else(|| {
                let id = row["modelProviderId"].as_str()?;
                Some(
                    model_groups
                        .get(id)
                        .copied()
                        .or_else(|| id.split_once("::").map(|(g, _)| g))
                        .unwrap_or(id),
                )
            })
            .map(str::to_owned)
    };
    let in_window = |at: &Value| at.as_str().and_then(utc).map(|at| at >= start && at < now);

    for row in &log.rows {
        if let Some(requests) = row["requestBreakdown"].as_array().filter(|r| !r.is_empty()) {
            for request in requests {
                let Some(id) = request["id"].as_str() else {
                    spend.has_gaps = true;
                    continue;
                };
                if !request["groupId"]
                    .as_str()
                    .is_some_and(|id| group_ids.contains(id))
                {
                    continue;
                }
                match in_window(&request["at"]) {
                    Some(true) if seen.insert(id) => {
                        spend.observe(&request["estimatedCostUsd"], 1)?
                    }
                    None => spend.has_gaps = true,
                    _ => {}
                }
            }
            // A count mismatch records observations the writer could not attribute.
            if let Some(count) = row["providerRequestCount"].as_u64()
                && count > requests.len() as u64
                && row_group(row).is_some_and(|id| group_ids.contains(id.as_str()))
            {
                match in_window(&row["at"]) {
                    Some(true) => spend.observe(&Value::Null, count - requests.len() as u64)?,
                    None => spend.has_gaps = true,
                    Some(false) => {}
                }
            }
            continue;
        }
        if !row_group(row).is_some_and(|id| group_ids.contains(id.as_str())) {
            continue;
        }
        match in_window(&row["at"]) {
            Some(true) => spend.observe(
                &row["estimatedCostUsd"],
                row["providerRequestCount"]
                    .as_u64()
                    .unwrap_or(1)
                    .clamp(1, 1_000_000),
            )?,
            None => spend.has_gaps = true,
            _ => {}
        }
    }
    Ok((spend, log.truncated))
}

pub fn channel_budget(
    home: &Path,
    group_id: &str,
    now_utc: Option<&str>,
) -> Result<ChannelBudgetView> {
    let now = match now_utc {
        Some(value) => utc(value).ok_or(StoreError::InvalidInput)?,
        None => Utc::now(),
    };
    let stored = ModelConfigStore::new(home).read()?;
    let row = group(&stored.value, group_id)?;
    let config = config_of(row)?;
    let defaults = ChannelSpendBudgetConfig::default();
    let budget = config.as_ref().unwrap_or(&defaults);
    let m = month(row, budget, now)?;
    let mut view = ChannelBudgetView {
        revision: stored.source_revision,
        config: config.clone(),
        period_key: m.key.clone(),
        local_budget: None,
    };
    if budget.enabled == Some(false)
        || !matches!(row["authMethod"].as_str(), None | Some("api_key"))
    {
        return Ok(view);
    }
    let shared = budget.shared_project_key.as_deref();
    let related = related_groups(&stored.value, row, shared);
    let mut groups = HashSet::new();
    let mut anchors = Vec::new();
    let mut anchor_expired = false;
    for candidate in related {
        let candidate_budget = config_of(candidate)?.unwrap_or_default();
        if month(candidate, &candidate_budget, now)?.zone != m.zone {
            return Err(StoreError::InvalidInput);
        }
        groups.insert(candidate["id"].as_str().ok_or(StoreError::InvalidInput)?);
        if let Some(anchor) = candidate_budget.anchor {
            if let Some(at) = valid_anchor(&anchor, &m, now) {
                anchors.push((anchor, at));
            } else if anchor.period_key != m.key {
                anchor_expired = true;
            }
        }
    }
    let anchor_conflict = anchors.len() > 1;
    let (anchor, start) = if anchors.len() == 1 {
        let (anchor, at) = anchors.pop().unwrap();
        (Some(anchor), at)
    } else {
        (None, m.start)
    };
    if config.is_none()
        || (budget.enabled != Some(true)
            && budget.monthly_limit_usd.is_none()
            && budget.anchor.is_none()
            && anchor.is_none())
    {
        return Ok(view);
    }

    let (spend, truncated) = summarize(home, &stored.value, &groups, start, now)?;
    let coverage = spend.coverage();
    let local = (!matches!(coverage, BudgetCoverage::None)).then_some(spend.total);
    let estimate = match (anchor.as_ref(), local) {
        (Some(a), Some(delta)) => Some(
            a.amount_usd
                .checked_add(delta)
                .ok_or(StoreError::InvalidInput)?,
        ),
        (Some(a), None) => Some(a.amount_usd),
        (None, local) => local,
    };
    let (limit, limit_source) =
        if let Some(limit) = budget.monthly_limit_usd.filter(|v| *v > Usd::ZERO) {
            (Some(limit), BudgetLimitSource::Configured)
        } else if let Some(limit) = anchor.as_ref().and_then(|a| a.monthly_limit_usd) {
            (Some(limit), BudgetLimitSource::Anchor)
        } else {
            (None, BudgetLimitSource::None)
        };
    let fraction = estimate.zip(limit).map(|(n, l)| n.as_f64() / l.as_f64());
    let [warn, critical] = budget.warn_thresholds.unwrap_or([0.80, 0.95]);
    let alert = match fraction {
        Some(_)
            if estimate
                .zip(limit)
                .is_some_and(|(spend, limit)| spend >= limit) =>
        {
            BudgetAlert::Exceeded
        }
        Some(p) if p >= critical => BudgetAlert::Critical,
        Some(p) if p >= warn => BudgetAlert::Warning,
        _ => BudgetAlert::Normal,
    };
    let source_kind = match anchor.as_ref().map(|a| a.source) {
        Some(SpendAnchorSource::AiStudioBrowser) => BudgetSourceKind::AnchorPlusLocal,
        Some(SpendAnchorSource::Manual) => BudgetSourceKind::ManualAnchorPlusLocal,
        None => BudgetSourceKind::LocalEstimate,
    };
    let utc_text = |t: DateTime<Utc>| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    view.local_budget = Some(ChannelLocalBudgetSnapshot {
        group_id: group_id.to_owned(),
        period_key: m.key,
        reset_timezone: m.zone.name().to_owned(),
        window_start_utc: utc_text(m.start),
        window_end_utc: utc_text(m.end),
        next_reset_at_utc: utc_text(m.end),
        effective_limit_usd: limit,
        limit_source,
        estimated_spend_usd: estimate,
        local_delta_spend_usd: local,
        anchor_active: anchor.is_some(),
        anchor_expired,
        anchor,
        source_kind,
        scope_label: if shared.is_some() {
            BudgetScope::SharedProject
        } else {
            BudgetScope::ChannelGroup
        },
        coverage,
        unpriced_request_count: spend.unknown,
        truncated,
        percent_used: fraction.map(|n| n * 100.0),
        alert_level: alert,
        pricing_note: if anchor_conflict {
            Some("conflicting_project_anchors")
        } else if spend.has_gaps || spend.unknown > 0 {
            Some("local_coverage_gap")
        } else if !matches!(source_kind, BudgetSourceKind::LocalEstimate) {
            Some("anchor_may_lag")
        } else {
            None
        },
    });
    Ok(view)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture(channels: Value, requests: &[Value]) -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        fs::write(
            home.path().join("llm-providers.json"),
            json!({"version": 2, "channels": channels, "models": []}).to_string(),
        )
        .unwrap();
        fs::create_dir(home.path().join("usage")).unwrap();
        let entries: String = requests.iter().map(|r| format!("{r}\n")).collect();
        fs::write(home.path().join("usage/requests.jsonl"), entries).unwrap();
        home
    }

    fn snapshot(home: &Path, at: &str) -> Value {
        serde_json::to_value(
            channel_budget(home, "google", Some(at))
                .unwrap()
                .local_budget,
        )
        .unwrap()
    }

    #[test]
    fn pacific_months_use_pdt_and_pst() {
        let home = fixture(
            json!([{"id":"google","channelId":"google-ai",
                "spendBudget":{"monthlyLimitUsd":"200"}}]),
            &[],
        );
        let spring = snapshot(home.path(), "2026-06-01T07:00:00Z");
        let autumn = snapshot(home.path(), "2026-12-01T08:00:00Z");
        assert_eq!(spring["periodKey"], "2026-06");
        assert_eq!(spring["windowStartUtc"], "2026-06-01T07:00:00Z");
        assert_eq!(spring["nextResetAtUtc"], "2026-07-01T07:00:00Z");
        assert_eq!(autumn["windowStartUtc"], "2026-12-01T08:00:00Z");
        assert_eq!(autumn["nextResetAtUtc"], "2027-01-01T08:00:00Z");
        assert_eq!(
            snapshot(home.path(), "2026-12-01T07:59:59.999Z")["periodKey"],
            "2026-11"
        );
    }

    #[test]
    fn anchors_cut_request_timestamps_and_shared_groups_dedupe() {
        let requests = [
            json!({"usageScope":"runtime_turn","at":"2026-12-02T10:00:00Z","providerRequestCount":5,
            "requestBreakdown":[
                {"id":"pre","groupId":"google","at":"2026-11-30T15:59:59Z","estimatedCostUsd":"20"},
                {"id":"boundary","groupId":"other","at":"2026-11-30T16:00:00Z","estimatedCostUsd":"2.42"},
                {"id":"missing","groupId":"other","at":"2026-11-30T16:00:01Z","estimatedCostUsd":null},
                {"id":"now","groupId":"google","at":"2026-11-30T17:00:00Z","estimatedCostUsd":"1"},
                {"id":"new-month","groupId":"google","at":"2026-12-01T08:00:00Z","estimatedCostUsd":"10"}
            ]}),
            json!({"usageScope":"runtime_turn","providerRequestCount":1,
                "requestBreakdown":[{"id":"boundary","groupId":"google","at":"2026-11-30T16:00:00Z","estimatedCostUsd":"2.42"}]}),
            json!({"usageScope":"runtime_turn","groupId":"google","at":"2026-12-01T09:00:00Z","estimatedCostUsd":2.85}),
        ];
        let home = fixture(
            json!([
                {"id":"google","channelId":"google-ai","spendBudget":{"monthlyLimitUsd":"105","sharedProjectKey":"project"}},
                {"id":"other","channelId":"google-ai","spendBudget":{"sharedProjectKey":"project",
                    "anchor":{"periodKey":"2026-11","amountUsd":"102.58","monthlyLimitUsd":"200",
                        "source":"ai_studio_browser","capturedAtUtc":"2026-11-30T16:00:00Z"}}}
            ]),
            &requests,
        );
        let at = snapshot(home.path(), "2026-11-30T17:00:00Z");
        assert_eq!(at["estimatedSpendUsd"], "105");
        assert_eq!(at["localDeltaSpendUsd"], "2.42");
        assert_eq!(at["effectiveLimitUsd"], "105");
        assert_eq!(at["anchorActive"], true);
        assert_eq!(at["scopeLabel"], "shared_project");
        assert_eq!(at["coverage"], "partial");
        assert_eq!(at["unpricedRequestCount"], 1);
        assert_eq!(at["percentUsed"].as_f64(), Some(100.0));
        assert_eq!(at["alertLevel"], "exceeded");

        let rolled = snapshot(home.path(), "2026-12-01T10:00:00Z");
        assert_eq!(rolled["anchorExpired"], true);
        assert_eq!(rolled["anchorActive"], false);
        assert_eq!(rolled["coverage"], "complete");
        assert_eq!(rolled["estimatedSpendUsd"], "12.85");
    }

    #[test]
    fn truncated_and_unpriced_windows_keep_their_coverage() {
        let home = fixture(
            json!([{"id":"google","channelId":"google-ai",
                "spendBudget":{"anchor":{"periodKey":"2026-11","amountUsd":"4.10",
                    "source":"manual","capturedAtUtc":"2026-11-01T07:00:00Z"}}}]),
            &[],
        );
        let path = home.path().join("usage/requests.jsonl");
        let unpriced = json!({"id":"missing","usageScope":"runtime_turn","groupId":"google",
            "providerRequestCount":2,"at":"2026-11-02T08:00:00Z","estimatedCostUsd":null});
        let unrelated = json!({"id":"elsewhere","usageScope":"call","groupId":"elsewhere",
            "at":"2026-11-02T08:00:00Z","estimatedCostUsd":"2"});
        fs::write(
            &path,
            format!("{}{unpriced}\n", format!("{unrelated}\n").repeat(50_005)),
        )
        .unwrap();
        let at = snapshot(home.path(), "2026-11-05T17:00:00Z");
        assert_eq!(at["coverage"], "none");
        assert_eq!(at["estimatedSpendUsd"], "4.1");
        assert_eq!(at["localDeltaSpendUsd"], Value::Null);
        assert_eq!(at["truncated"], true);
        assert_eq!(at["unpricedRequestCount"], 2);
    }
}

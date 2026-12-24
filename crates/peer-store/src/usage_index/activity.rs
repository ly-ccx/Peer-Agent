//! Complete filtered attribution and trends, independent of detail pagination.
use super::{
    CostTotals, Filter, MATCHED, Result, Source, UsageIndex, facts::Fact, format_date, parse_date,
};
use chrono::{DateTime, TimeDelta, Timelike, Utc};
use chrono_tz::Tz;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ActivityInterval {
    Hour,
    Day,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityMetrics {
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    total_tokens: u64,
    observations: u64,
    sessions: usize,
    turns: u64,
    provider_request_count: u64,
    unknown_request_counts: u64,
    missing_prices: u64,
    #[serde(flatten)]
    costs: CostTotals,
}

impl ActivityMetrics {
    fn record(&mut self, fact: &Fact) {
        self.input_tokens += fact.input_tokens;
        self.output_tokens += fact.output_tokens;
        self.cache_read_tokens += fact.cache_read_tokens;
        self.cache_write_tokens += fact.cache_write_tokens;
        self.total_tokens += fact.unsplit_tokens
            + fact.input_tokens
            + fact.output_tokens
            + fact.cache_read_tokens
            + fact.cache_write_tokens;
        self.observations += 1;
        self.turns += fact.turns.unwrap_or_default();
        self.provider_request_count += fact.provider_request_count.unwrap_or_default();
        self.unknown_request_counts +=
            u64::from(fact.provider_request_count.is_none() || fact.protocol_calls > 0);
        self.missing_prices += fact.missing_prices.unwrap_or_default();
        for cost in &fact.costs {
            self.costs
                .record(cost.basis, &cost.currency, cost.amount.as_f64());
        }
    }
}

#[derive(Default)]
struct ActivityGroup {
    metrics: ActivityMetrics,
    sessions: HashSet<(Source, String)>,
}

impl ActivityGroup {
    fn record(&mut self, session: &(Source, String), fact: &Fact) {
        self.metrics.record(fact);
        if !self.sessions.contains(session) {
            self.sessions.insert(session.clone());
        }
        self.metrics.sessions = self.sessions.len();
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityRow {
    key: Option<String>,
    group_id: Option<String>,
    runtime_kind: Option<String>,
    subscription: bool,
    #[serde(flatten)]
    metrics: ActivityMetrics,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityBucket {
    period: String,
    #[serde(flatten)]
    metrics: ActivityMetrics,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Activity {
    totals: ActivityMetrics,
    by_model: Vec<ActivityRow>,
    by_bot: Vec<ActivityRow>,
    by_runtime: Vec<ActivityRow>,
    by_role: Vec<ActivityRow>,
    by_channel: Vec<ActivityRow>,
    interval: ActivityInterval,
    trend: Vec<ActivityBucket>,
    unverified_local: BTreeMap<Source, ActivityMetrics>,
}

#[derive(Default, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    value: Option<String>,
    group_id: Option<String>,
    runtime_kind: Option<String>,
    subscription: bool,
}

impl Key {
    fn value(value: Option<String>) -> Self {
        Self {
            value,
            ..Self::default()
        }
    }
}

type Groups = BTreeMap<Key, ActivityGroup>;

fn rows(groups: Groups) -> Vec<ActivityRow> {
    let mut rows: Vec<_> = groups
        .into_iter()
        .map(|(key, group)| ActivityRow {
            key: key.value,
            group_id: key.group_id,
            runtime_kind: key.runtime_kind,
            subscription: key.subscription,
            metrics: group.metrics,
        })
        .collect();
    rows.sort_by_key(|row| std::cmp::Reverse(row.metrics.total_tokens));
    rows
}

struct Calendar {
    zone: Tz,
    interval: ActivityInterval,
}

impl Calendar {
    fn period(&self, date: DateTime<Utc>) -> String {
        let local = date.with_timezone(&self.zone);
        match self.interval {
            ActivityInterval::Hour => {
                let elapsed = TimeDelta::seconds(i64::from(local.minute() * 60 + local.second()))
                    + TimeDelta::nanoseconds(i64::from(local.nanosecond()));
                (local - elapsed).to_rfc3339()
            }
            ActivityInterval::Day => local.date_naive().to_string(),
        }
    }

    fn empty_buckets(
        &self,
        from: Option<DateTime<Utc>>,
        until: Option<DateTime<Utc>>,
    ) -> BTreeMap<String, ActivityGroup> {
        let (Some(from), Some(until)) = (from, until) else {
            return BTreeMap::new();
        };
        match self.interval {
            ActivityInterval::Hour => {
                std::iter::successors(Some(from), |at| at.checked_add_signed(TimeDelta::hours(1)))
                    .take_while(|at| *at < until)
                    .take(26)
                    .chain(std::iter::once(until - TimeDelta::nanoseconds(1)))
                    .map(|at| (self.period(at), ActivityGroup::default()))
                    .collect()
            }
            ActivityInterval::Day => from
                .with_timezone(&self.zone)
                .date_naive()
                .iter_days()
                .take_while(|day| {
                    *day <= (until - TimeDelta::nanoseconds(1))
                        .with_timezone(&self.zone)
                        .date_naive()
                })
                .take(366)
                .map(|day| (day.to_string(), ActivityGroup::default()))
                .collect(),
        }
    }
}

impl UsageIndex {
    /// All facets and trend points share one deduplicated read transaction.
    pub fn activity(
        &self,
        sources: &[Source],
        q: &Filter,
        zone: &str,
        interval: ActivityInterval,
    ) -> Result<Activity> {
        let calendar = Calendar {
            zone: zone.parse()?,
            interval,
        };
        let from = parse_date(&q.from)?;
        let until = parse_date(&q.until)?;
        if matches!(interval, ActivityInterval::Hour)
            && !matches!((from, until), (Some(from), Some(until)) if until - from <= TimeDelta::hours(26))
        {
            return Err("invalid_usage_period".into());
        }
        let mut trend = calendar.empty_buckets(from, until);
        let from = from.map(format_date);
        let until = until.map(format_date);
        let mut total = ActivityGroup::default();
        let mut unverified_local = BTreeMap::<Source, ActivityGroup>::new();
        let mut by_model = Groups::new();
        let mut by_bot = Groups::new();
        let mut by_role = Groups::new();
        let mut by_channel = Groups::new();
        let mut by_runtime = Groups::new();
        let transaction = self.db.unchecked_transaction()?;
        let mut statement =
            transaction.prepare(&format!("{MATCHED} SELECT stream,fact FROM matched"))?;
        for source in sources.iter().copied().collect::<BTreeSet<_>>() {
            // An L1 turn can aggregate multiple upstream requests and have no
            // stable event key. Overlap with that session must remain separate.
            let peer_sessions = if source == Source::Peer {
                HashSet::new()
            } else {
                let mut peers = transaction.prepare(
                    "SELECT DISTINCT fact->>'upstreamSessionId' FROM observations
                    WHERE source='peer' AND fact->>'runtimeKind'=?1
                      AND (?2 IS NULL OR fact->>'at'>=?2) AND (?3 IS NULL OR fact->>'at'<?3)",
                )?;
                peers
                    .query_map(params![source.name(), from, until], |row| {
                        row.get::<_, Option<String>>(0)
                    })?
                    .collect::<rusqlite::Result<HashSet<_>>>()?
            };
            let mut observations = statement.query(params![
                source.name(),
                q.runtime_kind
                    .as_deref()
                    .map(crate::usage_queries::canonical_runtime),
                q.bot_id,
                q.matter_id,
                q.workspace_id,
                q.group_id,
                q.account_scope,
                q.account_usage_revision,
                from,
                until
            ])?;
            while let Some(observation) = observations.next()? {
                let fact: Fact = serde_json::from_str(&observation.get::<_, String>(1)?)?;
                let session = (
                    source,
                    match &fact.conversation_id {
                        Some(id) => id.clone(),
                        None => observation.get(0)?,
                    },
                );
                if !peer_sessions.is_empty()
                    && (fact.conversation_id.is_none()
                        || peer_sessions.contains(&None)
                        || peer_sessions.contains(&fact.conversation_id))
                {
                    unverified_local
                        .entry(source)
                        .or_default()
                        .record(&session, &fact);
                    continue;
                }
                let runtime = fact
                    .runtime_kind
                    .clone()
                    .unwrap_or_else(|| source.name().into());
                let model = Key {
                    value: fact
                        .model
                        .clone()
                        .or_else(|| fact.model_provider_id.clone()),
                    group_id: fact.group_id.clone(),
                    runtime_kind: Some(runtime.clone()),
                    subscription: fact.cost_basis == Some(super::CostBasis::SubscriptionEquivalent),
                };
                let at = DateTime::parse_from_rfc3339(&fact.at)?.to_utc();
                total.record(&session, &fact);
                trend
                    .entry(calendar.period(at))
                    .or_default()
                    .record(&session, &fact);
                by_model.entry(model).or_default().record(&session, &fact);
                by_bot
                    .entry(Key::value(fact.bot_id.clone()))
                    .or_default()
                    .record(&session, &fact);
                by_role
                    .entry(Key::value(fact.role.clone()))
                    .or_default()
                    .record(&session, &fact);
                by_channel
                    .entry(Key::value(
                        fact.group_id
                            .clone()
                            .or_else(|| fact.runtime_channel.clone()),
                    ))
                    .or_default()
                    .record(&session, &fact);
                by_runtime
                    .entry(Key::value(Some(runtime)))
                    .or_default()
                    .record(&session, &fact);
            }
        }
        drop(statement);
        transaction.commit()?;
        // Fill missing calendar days between earliest and latest recorded day for unbounded
        // "All" queries so multi-day trends never collapse into disconnected sticks.
        if matches!(interval, ActivityInterval::Day)
            && (from.is_none() || until.is_none())
            && trend.len() >= 2
            && let (Some(first), Some(last)) = (
                trend
                    .keys()
                    .next()
                    .and_then(|s| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()),
                trend
                    .keys()
                    .next_back()
                    .and_then(|s| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()),
            )
        {
            for day in first.iter_days().take_while(|d| *d <= last).take(366) {
                trend.entry(day.to_string()).or_default();
            }
        }
        let mut trend: Vec<_> = trend
            .into_iter()
            .map(|(period, group)| ActivityBucket {
                period,
                metrics: group.metrics,
            })
            .collect();
        if let ActivityInterval::Hour = interval {
            trend.sort_by_key(|bucket| DateTime::parse_from_rfc3339(&bucket.period).ok());
        }
        Ok(Activity {
            totals: total.metrics,
            by_model: rows(by_model),
            by_bot: rows(by_bot),
            by_role: rows(by_role),
            by_runtime: rows(by_runtime),
            by_channel: rows(by_channel),
            interval,
            trend,
            unverified_local: unverified_local
                .into_iter()
                .map(|(source, group)| (source, group.metrics))
                .collect(),
        })
    }
}

#[cfg(test)]
mod r45_gap_fill_tests {
    use super::*;

    #[test]
    fn unbounded_daily_activity_fills_missing_calendar_days() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        std::fs::create_dir_all(root.join("usage")).unwrap();
        let f1 = serde_json::json!({
            "schemaVersion": 2, "runtimeKind": "codex", "source": "runtime_protocol",
            "runId": "r1", "attemptId": "a1", "botId": "bot", "runtimeInstanceId": "local:codex",
            "upstreamEventId": "ev-1", "upstreamSessionId": "s-1", "id": "u1", "conversationId": "c1", "at": "2026-12-20T04:00:00Z",
            "usageScope": "runtime_turn", "providerRequestCount": 1, "inputTokens": 10, "outputTokens": 5
        });
        let f2 = serde_json::json!({
            "schemaVersion": 2, "runtimeKind": "codex", "source": "runtime_protocol",
            "runId": "r2", "attemptId": "a2", "botId": "bot", "runtimeInstanceId": "local:codex",
            "upstreamEventId": "ev-2", "upstreamSessionId": "s-2", "id": "u2", "conversationId": "c1", "at": "2026-12-24T04:00:00Z",
            "usageScope": "runtime_turn", "providerRequestCount": 2, "inputTokens": 20, "outputTokens": 10
        });
        std::fs::write(root.join("usage/requests.jsonl"), format!("{f1}\n{f2}\n")).unwrap();
        let mut index = UsageIndex::open(root).unwrap();
        index.refresh(root, Source::Peer).unwrap();
        let activity = index
            .activity(
                &[Source::Peer],
                &Filter::default(),
                "UTC",
                ActivityInterval::Day,
            )
            .unwrap();
        let periods: Vec<&str> = activity.trend.iter().map(|b| b.period.as_str()).collect();
        assert_eq!(
            periods,
            vec![
                "2026-12-20",
                "2026-12-21",
                "2026-12-22",
                "2026-12-23",
                "2026-12-24"
            ]
        );
    }
}

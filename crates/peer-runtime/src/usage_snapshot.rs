//! The Core owns one accounting query for both presentation hosts. Optional CLI
//! history is collected only after an explicit request, within its format root.
mod classic;
mod vendor;
use crate::{CancellationToken, subscription_quota};
pub use classic::ClassicProjection;
use peer_store::{
    usage_accounts::{AccountGeneration, UsageAccounts},
    usage_index::{Activity, ActivityInterval, DailyBucket, Filter, Source, UsageIndex},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Query {
    #[serde(skip)]
    pub budget_at: Option<String>,
    pub schema_version: Option<u32>,
    pub classic: Option<ClassicProjection>,
    pub filters: Filter,
    pub local_logs: Vec<Source>,
    pub refresh_subscription: bool,
    pub refresh_vendor: bool,
    #[serde(default)]
    pub include_daily: bool,
    pub include_activity: bool,
    pub activity_interval: Option<ActivityInterval>,
    pub window: Option<String>,
    pub timezone: Option<String>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnifiedUsageSnapshot {
    schema_version: u8,
    observed_at: String,
    catalog_version: &'static str,
    account: Option<AccountGeneration>,
    l1: Value,
    l2: Vec<Value>,
    l3: Value,
    pub l4: Value,
    interruptions: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daily: Option<Vec<DailyBucket>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub activity: Option<Activity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub classic: Option<Value>,
}
fn unavailable(reason: &str) -> Value {
    json!({"status":"unavailable","freshness":"unavailable","missingReason":reason})
}
fn now() -> String {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .expect("utc time")
}
fn layer(index: &mut UsageIndex, root: &Path, kind: Source, q: &Filter) -> Value {
    match index.refresh_for_query(root, kind, q) {
        Ok(coverage) => match index.page(kind, q) {
            Ok(page) => {
                json!({"source":kind,"status":if coverage.partial {"partial"} else {"observed"},
                "coverage":coverage,"observedAt":now(),"freshness":"current","page":page,"unit":"tokens"})
            }
            Err(_) => unavailable("usage_query_failed"),
        },
        Err(_) => unavailable("source_unavailable"),
    }
}
pub async fn snapshot(
    home: &Path,
    mut query: Query,
    cancel: &CancellationToken,
) -> Result<UnifiedUsageSnapshot, &'static str> {
    if query.schema_version.unwrap_or(1) != 1
        || query.local_logs.len() > 2
        || query.local_logs.contains(&Source::Peer)
        || query.filters.limit.is_some_and(|n| !(1..=500).contains(&n))
    {
        return Err("invalid_usage_query");
    }
    peer_store::usage_index::resolve_window(
        &mut query.filters,
        query.window.as_deref(),
        query.timezone.as_deref(),
    )?;
    let channel = query.filters.group_id.clone();
    let start_revision = channel
        .as_ref()
        .map(|_| UsageAccounts::source_revision(home))
        .transpose()
        .map_err(|_| "account_state_unavailable")?;
    let vendor_requested = query.refresh_vendor
        && (query.filters.account_scope.is_none()
            && query.filters.account_usage_revision.is_none());
    let account = |channel: &str| UsageAccounts::open(home)?.peer_channel(home, channel);
    let first = channel.as_deref().and_then(|c| account(c).ok().flatten());
    let home_local = home.to_owned();
    let scoped = first.as_ref().is_some_and(|g| {
        query
            .filters
            .account_scope
            .as_ref()
            .is_none_or(|s| s == &g.account_scope)
            && query
                .filters
                .account_usage_revision
                .as_ref()
                .is_none_or(|s| s == &g.account_usage_revision)
    });
    let session_only = first.is_none()
        && query.filters.account_scope.is_none()
        && query.filters.account_usage_revision.is_none();
    let current_budget = channel.as_deref().filter(|_| {
        scoped
            || query.filters.account_scope.is_none()
                && query.filters.account_usage_revision.is_none()
    });
    let current_budget = current_budget.map(str::to_owned);
    let (l1,l2,mut l4,classic,daily,activity) = tokio::task::spawn_blocking(move || {
        let mut index = UsageIndex::open(&home_local).ok();
        let l1 = match &mut index {
            Some(index) => layer(index, &home_local, Source::Peer, &query.filters),
            None => unavailable("index_unavailable"),
        };
        let mut l2 = Vec::new();
        let os_home = std::env::var_os(if cfg!(windows) {"USERPROFILE"} else {"HOME"}).map(PathBuf::from);
        for &kind in &query.local_logs {
            let observation = match (&mut index, os_home.as_deref()) {
                (Some(index), Some(home)) => layer(index, home, kind, &query.filters),
                _ => unavailable("log_root_unavailable"),
            };
            l2.push(json!({"source":kind,"observation":observation}));
        }
        let sources: Vec<_> = std::iter::once((Source::Peer, &l1))
            .chain(query.local_logs.into_iter().zip(l2.iter().map(|item| &item["observation"])))
            .filter_map(|(source, layer)| layer.get("page").map(|_| source))
            .collect();
        let zone = query.timezone.as_deref().unwrap_or("UTC");
        let daily = match index.as_ref().filter(|_| query.include_daily) {
            Some(index) => Some(index.daily(&sources, &query.filters, zone)
                .map_err(|_| "usage_daily_query_failed")?),
            None => None,
        };
        let activity = match index.as_ref().filter(|_| query.include_activity && !sources.is_empty()) {
            Some(index) => {
                let interval = query.activity_interval.unwrap_or(match query.window.as_deref() {
                    Some("5h" | "daily") => ActivityInterval::Hour,
                    _ => ActivityInterval::Day,
                });
                Some(index.activity(&sources, &query.filters, zone, interval)
                    .map_err(|_| "usage_activity_query_failed")?)
            }
            None => None,
        };
        let l4 = match current_budget.as_deref() {
            Some(id) => match peer_store::channel_budget::channel_budget(&home_local,id,query.budget_at.as_deref()) {
                Ok(view) => json!({"status":if view.local_budget.is_some() {"observed"} else {"unavailable"},
                    "currency":"USD","source":"channel_spend_budget","observedAt":now(),"warning":view.local_budget.as_ref().filter(|b|b.percent_used.is_some_and(|p|p>=85.)).map(|_|"local_budget_warning"),"freshness":"current","budget":view}),
                Err(error) => unavailable(error.code()),
            },
            None => unavailable("channel_required"),
        };
        let classic = query.classic.map(|view|view.collect(&home_local));
        Ok::<_, &'static str>((l1,l2,l4,classic,daily,activity))
    }).await.map_err(|_|"usage_index_unavailable")??;
    let mut l3 = unavailable(if query.refresh_subscription {
        "account_unverified"
    } else {
        "refresh_not_requested"
    });
    if let (true, Some(ch)) = (
        query.refresh_subscription && (scoped || session_only),
        channel.as_deref(),
    ) {
        l3 = match subscription_quota::fetch_subscription_windows(home, ch, cancel).await {
            None => unavailable("subscription_unavailable"),
            Some(windows) if account(ch).ok().flatten() == first => {
                let observed = time::OffsetDateTime::now_utc().unix_timestamp();
                let mut store =
                    UsageAccounts::open(home).map_err(|_| "account_store_unavailable")?;
                let mut facts = Vec::new();
                for window in windows {
                    let prediction = match (window.resets_at.as_deref(), first.as_ref()) {
                        (Some(reset), Some(g)) => store
                            .subscription_sample(
                                ch,
                                g,
                                &window.window,
                                reset,
                                observed,
                                window.used_percent,
                            )
                            .map_err(|_| "account_changed")?,
                        _ => None,
                    };
                    facts.push(
                        json!({"warning":(window.remaining_percent<=15).then_some("low_remaining"),
                        "unit":"percent","window":window,"burnRate":prediction}),
                    );
                }
                json!({"status":"observed","source":"official_subscription","freshness":"current","observedAt":observed,"windows":facts})
            }
            Some(_) => unavailable("account_changed"),
        };
    }
    if query.refresh_vendor
        && let Some(ch) = channel.as_deref()
        && (vendor_requested || scoped)
    {
        let at = now();
        match vendor::fetch(home, ch, cancel).await {
            Ok(official) => {
                if !official.windows.is_empty() && l3["status"] == "observed" {
                    l3["vendor"] = json!({"status":"observed","source":"official_api","freshness":"current","observedAt":at,"windows":official.windows});
                } else if !official.windows.is_empty() {
                    l3 = json!({"status":"observed","source":"official_api","freshness":"current","observedAt":at,"windows":official.windows});
                }
                l4["vendor"] = json!({"source":"official_api","status":if official.balances.is_empty() && official.spend.is_empty() {"unavailable"}else{"observed"},
                        "observedAt":at,"balances":official.balances,"spend":official.spend});
            }
            Err("account_changed") => return Err("account_changed"),
            Err(code) => l4["vendor"] = unavailable(code),
        }
    }
    let interruptions = match (scoped, channel.as_deref(), first.as_ref()) {
        (true, Some(ch), Some(g)) => UsageAccounts::open(home)
            .and_then(|db| db.interruptions(ch, g))
            .map_err(|_| "account_state_unavailable")?,
        _ => vec![],
    };
    if let Some(start) = start_revision
        && UsageAccounts::source_revision(home).map_err(|_| "account_state_unavailable")? != start
    {
        return Err("account_changed");
    }
    if let Some(ch) = channel.as_deref()
        && account(ch).map_err(|_| "account_state_unavailable")? != first
    {
        return Err("account_changed");
    }
    if cancel.is_cancelled() {
        return Err("CANCELLED");
    }
    Ok(UnifiedUsageSnapshot {
        schema_version: 1,
        observed_at: now(),
        catalog_version: peer_protocol::model_pricing::catalog_version(),
        account: first,
        l1,
        l2,
        l3,
        l4,
        interruptions,
        daily,
        activity,
        classic,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn daily_projection_is_opt_in_on_the_wire() {
        let root = tempfile::tempdir().unwrap();
        let ledger = root.path().join("usage");
        std::fs::create_dir(&ledger).unwrap();
        let at = (time::OffsetDateTime::now_utc() - time::Duration::hours(1))
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap();
        std::fs::write(ledger.join("requests.jsonl"), format!("{}\n", json!({
            "id":"request", "conversationId":"chat", "at":at, "inputTokens":7, "outputTokens":3,
            "estimatedCost":"1.25", "currency":"CNY", "costBasis":"api_actual", "pricingSource":"manual"
        }))).unwrap();
        let cancel = CancellationToken::new();
        for flag in [None, Some(false), Some(true)] {
            let mut params = json!({"window":"7d","timezone":"UTC"});
            if let Some(flag) = flag {
                params["includeDaily"] = json!(flag);
            }
            let query = serde_json::from_value(params).unwrap();
            let result =
                serde_json::to_value(snapshot(root.path(), query, &cancel).await.unwrap()).unwrap();
            assert_eq!(result["catalogVersion"], "2026-12-05");
            assert_eq!(result["l1"]["page"]["rows"][0]["costBasis"], "api_actual");
            assert_eq!(result["l1"]["page"]["rows"][0]["estimatedCost"], "1.25");
            assert_eq!(
                result["l1"]["page"]["totals"]["apiActualByCurrency"]["CNY"],
                1.25
            );
            if flag == Some(true) {
                let days = result["daily"].as_array().unwrap();
                assert_eq!(days.len(), 7);
                assert_eq!(
                    days.iter().find(|day| day["sessions"] == 1).unwrap()["totalTokens"],
                    10
                );
            } else {
                assert!(result.get("daily").is_none());
            }
        }
    }
}

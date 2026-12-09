//! The Core owns one accounting query for both presentation hosts. Optional CLI
//! history is collected only after an explicit request, within its format root.
mod cache;
mod classic;
mod official;
mod runtime_quotas;
pub(crate) mod transport;
mod vendor;
use crate::CancellationToken;
pub use classic::ClassicProjection;
use peer_store::{
    usage_accounts::{AccountGeneration, UsageAccounts},
    usage_index::{ActivityInterval, Filter, Source, UsageIndex},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::LazyLock,
    time::Duration,
};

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
    pub refresh_runtime: bool,
    pub force_refresh: bool,
    pub include_local_ledger: Option<bool>,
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
    #[serde(flatten)]
    local: Value,
    l3: Value,
    pub l4: Value,
    interruptions: Vec<Value>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    refresh_in_progress: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub classic: Option<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    quota_channels: Vec<Value>,
}
fn unavailable(reason: &str) -> Value {
    json!({"status":"unavailable","freshness":"unavailable","missingReason":reason})
}
pub(crate) fn credential_failure(error: crate::credentials::CredentialError) -> &'static str {
    use crate::credentials::CredentialError;
    match error {
        CredentialError::Timeout => "timeout",
        CredentialError::Busy | CredentialError::OAuthRefreshPending => "lock_busy",
        CredentialError::Cancelled => "CANCELLED",
        _ => "account_state_unavailable",
    }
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
type LocalResult = Result<Value, &'static str>;
static LOCAL: LazyLock<cache::Cache<(PathBuf, String), LocalResult>> =
    LazyLock::new(cache::Cache::new);

fn collect_local(home_local: &Path, query: Query) -> LocalResult {
    let mut index = UsageIndex::open(home_local).ok();
    let l1 = match &mut index {
        Some(index) => layer(index, home_local, Source::Peer, &query.filters),
        None => unavailable("index_unavailable"),
    };
    let mut l2 = Vec::new();
    let os_home =
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    for &kind in &query.local_logs {
        let observation = match (&mut index, os_home.as_deref()) {
            (Some(index), Some(home)) => layer(index, home, kind, &query.filters),
            _ => unavailable("log_root_unavailable"),
        };
        l2.push(json!({"source":kind,"observation":observation}));
    }
    let sources: Vec<_> = std::iter::once((Source::Peer, &l1))
        .chain(
            query
                .local_logs
                .iter()
                .copied()
                .zip(l2.iter().map(|item| &item["observation"])),
        )
        .filter_map(|(source, layer)| layer.get("page").map(|_| source))
        .collect();
    let zone = query.timezone.as_deref().unwrap_or("UTC");
    let daily = match index.as_ref().filter(|_| query.include_daily) {
        Some(index) => Some(
            index
                .daily(&sources, &query.filters, zone)
                .map_err(|_| "usage_daily_query_failed")?,
        ),
        None => None,
    };
    let activity = match index
        .as_ref()
        .filter(|_| query.include_activity && !sources.is_empty())
    {
        Some(index) => {
            let interval = query
                .activity_interval
                .unwrap_or(match query.window.as_deref() {
                    Some("5h" | "daily") => ActivityInterval::Hour,
                    _ => ActivityInterval::Day,
                });
            Some(
                index
                    .activity(&sources, &query.filters, zone, interval)
                    .map_err(|_| "usage_activity_query_failed")?,
            )
        }
        None => None,
    };
    let mut local = json!({"l1":l1, "l2":l2});
    if let Some(daily) = daily {
        local["daily"] = json!(daily);
    }
    if let Some(activity) = activity {
        local["activity"] = json!(activity);
    }
    Ok(local)
}

async fn local(home: PathBuf, query: Query, key: Option<String>) -> LocalResult {
    if query.include_local_ledger == Some(false) {
        return Ok(json!({"l1":unavailable("local_ledger_not_requested"),"l2":[]}));
    }
    let force = query.force_refresh;
    if let Some(key) = key {
        let ledger = home.join("usage/requests.jsonl");
        let version = tokio::task::spawn_blocking(move || {
            ledger
                .metadata()
                .ok()
                .map(|meta| peer_store::file_stat_token(&meta))
        })
        .await
        .map_err(|_| "usage_index_unavailable")?;
        let key = (home.clone(), format!("{key}/{version:?}"));
        let (value, _) = LOCAL
            .read(key, force, false, None, move |_| async move {
                let value = tokio::task::spawn_blocking(move || collect_local(&home, query))
                    .await
                    .unwrap_or(Err("usage_index_unavailable"));
                let ttl = if value
                    .as_ref()
                    .is_ok_and(|v| v["l1"]["status"] != "unavailable")
                {
                    20
                } else {
                    2
                };
                (value, Duration::from_secs(ttl))
            })
            .await?;
        return (*value).clone();
    }
    tokio::task::spawn_blocking(move || collect_local(&home, query))
        .await
        .map_err(|_| "usage_index_unavailable")?
}

fn read_budget(home: &Path, channel: Option<&str>, at: Option<&str>) -> Value {
    let Some(id) = channel else {
        return unavailable("channel_required");
    };
    match peer_store::channel_budget::channel_budget(home, id, at) {
        Ok(view) => {
            json!({"status":if view.local_budget.is_some() {"observed"} else {"unavailable"},
            "currency":"USD","source":"channel_spend_budget","observedAt":now(),
            "warning":view.local_budget.as_ref().filter(|b|b.percent_used.is_some_and(|p|p>=85.)).map(|_|"local_budget_warning"),
            "freshness":"current","budget":view})
        }
        Err(error) => unavailable(error.code()),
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
    let f = &query.filters;
    let explicit_scope = f.account_scope.is_some() || f.account_usage_revision.is_some();
    let channel = f.group_id.clone();
    let mut cache_key = channel.is_none().then(|| {
        json!([
            query.window,
            query.timezone,
            query.local_logs,
            query.include_daily,
            query.include_activity,
            query.activity_interval,
            f.runtime_kind,
            f.bot_id,
            f.matter_id,
            f.workspace_id,
            f.account_scope,
            f.account_usage_revision,
            f.from,
            f.until,
            f.offset,
            f.limit
        ])
        .to_string()
    });
    peer_store::usage_index::resolve_window(
        &mut query.filters,
        query.window.as_deref(),
        query.timezone.as_deref(),
    )?;
    if let Some(key) = &mut cache_key
        && query.window.as_deref() != Some("5h")
    {
        key.push_str(query.filters.from.as_deref().unwrap_or_default());
    }
    let identity = match channel.as_deref() {
        Some(channel) => Some(official::identity(home, channel).await?),
        None => None,
    };
    let first = identity
        .as_ref()
        .and_then(|identity| identity.generation.as_ref());
    let scoped = first.is_some_and(|g| {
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
    let classic = query.classic.take();
    let budget_at = query.budget_at.take();
    let admit = scoped || !explicit_scope;
    let refresh_subscription = query.refresh_subscription;
    let refresh_vendor = query.refresh_vendor;
    let refresh_runtime = query.refresh_runtime;
    let force = query.force_refresh;
    let runtime_cancel = cancel.clone();
    let (local, official, other, runtime) = tokio::join!(
        local(home.to_owned(), query, cache_key),
        async {
            if let (Some(channel), Some(identity)) = (&channel, &identity)
                && admit
                && (refresh_subscription || refresh_vendor)
            {
                return official::read(
                    home,
                    channel,
                    identity,
                    refresh_subscription,
                    refresh_vendor,
                    force,
                    cancel,
                )
                .await;
            }
            let l3 = if refresh_subscription {
                "account_unverified"
            } else {
                "refresh_not_requested"
            };
            Ok((official::Official::unavailable(l3, None), false))
        },
        {
            let home = home.to_owned();
            let channel = channel.clone();
            let generation = first.cloned();
            tokio::task::spawn_blocking(move || {
                let budget = read_budget(
                    &home,
                    channel.as_deref().filter(|_| admit),
                    budget_at.as_deref(),
                );
                let classic = classic.map(|view| view.collect(&home));
                let interruptions =
                    match (channel.as_deref(), generation.as_ref().filter(|_| scoped)) {
                        (Some(channel), Some(generation)) => UsageAccounts::open(&home)
                            .and_then(|db| db.interruptions(channel, generation))
                            .map_err(|_| "account_state_unavailable")?,
                        _ => vec![],
                    };
                Ok::<_, &'static str>((budget, classic, interruptions))
            })
        },
        async move {
            if !refresh_runtime {
                return Vec::new();
            }
            runtime_quotas::collect(force, &runtime_cancel).await
        }
    );
    let (mut l4, classic, interruptions) = other.map_err(|_| "usage_index_unavailable")??;
    let (official, refresh_in_progress) = official?;
    let quota_channels = {
        let account = channel
            .as_deref()
            .and_then(|group| configured_account_key(home, group));
        let mut cards = provider_quota_cards(&official.l3, official.vendor.as_ref(), account);
        let runtime = if channel.is_none() && refresh_runtime {
            suppress_duplicate_codex(runtime, &chatgpt_oauth_accounts(home))
        } else {
            runtime
        };
        cards.extend(runtime);
        crate::quota_projection::dedup_channels(cards)
    };
    if let Some(vendor) = official.vendor {
        l4["vendor"] = vendor;
    }
    if let Some(identity) = identity.as_ref()
        && UsageAccounts::source_revision(home).map_err(|_| "account_state_unavailable")?
            != identity.stamp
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
        account: first.cloned(),
        local: local?,
        l3: official.l3,
        l4,
        interruptions,
        refresh_in_progress,
        classic,
        quota_channels,
    })
}

fn chatgpt_oauth_accounts(home: &Path) -> HashSet<String> {
    let Ok(config) = crate::model_config::read(&home.join("llm-providers.json")) else {
        return HashSet::new();
    };
    enabled_chatgpt_accounts(&config)
}

fn enabled_chatgpt_accounts(config: &Value) -> HashSet<String> {
    config["channels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| {
            row["authMethod"] == "oauth_chatgpt"
                && row["enabled"] != false
                && row["oauthConfigured"] == true
        })
        .filter_map(|row| {
            row["oauthAccountId"]
                .as_str()
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        })
        .collect()
}

/// An unscoped runtime refresh has no provider card to merge with. Drop a
/// Codex CLI card when its account is already the enabled ChatGPT OAuth login.
fn suppress_duplicate_codex(cards: Vec<Value>, accounts: &HashSet<String>) -> Vec<Value> {
    cards
        .into_iter()
        .filter(|card| {
            card["channelId"] != "codex"
                || card["accountKey"]
                    .as_str()
                    .is_none_or(|key| !accounts.contains(key))
        })
        .collect()
}

fn configured_account_key(home: &Path, group: &str) -> Option<String> {
    let config = crate::model_config::read(&home.join("llm-providers.json")).ok()?;
    config["channels"]
        .as_array()?
        .iter()
        .find(|row| row["id"].as_str() == Some(group) || row["groupId"].as_str() == Some(group))?
        .get("oauthAccountId")?
        .as_str()
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn quota_window(item: &Value) -> Value {
    item.get("window").cloned().unwrap_or_else(|| item.clone())
}

fn provider_quota_cards(
    l3: &Value,
    vendor: Option<&Value>,
    account_key: Option<String>,
) -> Vec<Value> {
    let observed =
        l3["status"] == "observed" || vendor.is_some_and(|layer| layer["status"] == "observed");
    if !observed {
        return Vec::new();
    }
    let Some(channel_id) = l3["channelId"]
        .as_str()
        .or_else(|| vendor.and_then(|layer| layer["channelId"].as_str()))
        .filter(|value| !value.is_empty())
    else {
        return Vec::new();
    };
    let mut windows = Vec::new();
    for layer in [Some(l3), vendor] {
        let Some(layer) = layer else { continue };
        if let Some(rows) = layer["windows"].as_array() {
            windows.extend(rows.iter().map(quota_window));
        }
        if let Some(rows) = layer["vendor"]["windows"].as_array() {
            windows.extend(rows.iter().map(quota_window));
        }
    }
    let balances = vendor
        .and_then(|layer| layer["balances"].as_array())
        .cloned()
        .unwrap_or_default();
    let spend = vendor
        .and_then(|layer| layer["spend"].as_array())
        .cloned()
        .unwrap_or_default();
    let freshness = if l3["freshness"] == "stale"
        || vendor.is_some_and(|layer| layer["freshness"] == "stale")
    {
        "stale"
    } else {
        "fresh"
    };
    let failure = l3["refreshFailure"]
        .as_str()
        .or_else(|| vendor.and_then(|layer| layer["refreshFailure"].as_str()))
        .map(str::to_owned);
    let plan = l3["planTier"]
        .as_str()
        .or_else(|| vendor.and_then(|layer| layer["planTier"].as_str()))
        .map(str::to_owned);
    let mut card = crate::quota_projection::channel_card(
        channel_id,
        "provider",
        plan,
        freshness,
        failure,
        account_key,
        windows,
        balances,
        spend,
    );
    if l3["credits"].is_object() {
        crate::quota_projection::copy_credits(&mut card, &l3["credits"]);
    }
    vec![card]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn quota_only_fan_out_skips_the_index_and_does_not_wait_for_a_directory_writer() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        std::fs::write(
            home.join("llm-providers.json"),
            json!({
                "version": 2, "models": [], "channels": [
                    {"id":"a","channelId":"custom","apiKeyConfigured":true,"authMethod":"api_key"},
                    {"id":"b","channelId":"custom","apiKeyConfigured":true,"authMethod":"api_key"},
                    {"id":"c","channelId":"custom","apiKeyConfigured":true,"authMethod":"api_key"},
                    {"id":"d","channelId":"custom","apiKeyConfigured":true,"authMethod":"api_key"}
                ]
            })
            .to_string(),
        )
        .unwrap();
        let guard = peer_store::ModelConfigStore::new(home)
            .begin(Duration::from_secs(1), None)
            .unwrap();
        let cancel = CancellationToken::new();
        let read = |id| {
            let query = serde_json::from_value(json!({
                "filters":{"groupId":id},"includeLocalLedger":false,"refreshVendor":true,"includeDaily":true
            })).unwrap();
            snapshot(home, query, &cancel)
        };
        let (a, b, c, d) = tokio::time::timeout(Duration::from_secs(1), async {
            tokio::join!(read("a"), read("b"), read("c"), read("d"))
        })
        .await
        .unwrap();
        for answer in [a, b, c, d] {
            let value = json!(answer.unwrap());
            assert_eq!(value["l1"]["missingReason"], "local_ledger_not_requested");
            assert_eq!(
                value["l4"]["vendor"]["missingReason"],
                "endpoint_not_supported"
            );
            assert!(value.get("daily").is_none());
        }
        assert!(!home.join("usage/runtime-usage.sqlite").exists());
        guard.finish().unwrap();
    }

    #[tokio::test]
    async fn aggregate_reuses_known_results_and_rechecks_after_a_ledger_append() {
        use std::io::Write;
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        let dir = home.join("usage");
        std::fs::create_dir(&dir).unwrap();
        let mut ledger = std::fs::File::create(dir.join("requests.jsonl")).unwrap();
        let at = (time::OffsetDateTime::now_utc() - time::Duration::hours(1))
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap();
        let append = |ledger: &mut std::fs::File, id| {
            writeln!(
                ledger,
                "{}",
                json!({
                    "id":id,"conversationId":"fixture","at":at,"inputTokens":7,"outputTokens":3
                })
            )
            .unwrap()
        };
        append(&mut ledger, "one");
        let cancel = CancellationToken::new();
        let read = || snapshot(home, Query::default(), &cancel);
        let initial = json!(read().await.unwrap());
        let warm = json!(read().await.unwrap());
        assert_eq!(initial["l1"], warm["l1"]);
        append(&mut ledger, "two");
        let updated = json!(read().await.unwrap());
        assert_eq!(updated["l1"]["page"]["totals"]["inputTokens"], 14);
        assert_ne!(updated["l1"], initial["l1"]);
    }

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

    #[test]
    fn unscoped_codex_drops_only_the_same_chatgpt_account() {
        use std::collections::HashSet;
        let card = |account: &str| {
            json!({
                "channelId": "codex",
                "sourceKind": "runtime",
                "freshness": "fresh",
                "planTier": "Pro",
                "accountKey": account,
                "windows": []
            })
        };
        let accounts = HashSet::from(["acct-1".to_owned()]);
        assert!(suppress_duplicate_codex(vec![card("acct-1")], &accounts).is_empty());
        let other = crate::quota_projection::dedup_channels(suppress_duplicate_codex(
            vec![
                card("acct-2"),
                json!({"channelId":"cursor","sourceKind":"runtime","windows":[]}),
            ],
            &accounts,
        ));
        assert_eq!(other[0]["channelId"], "codex");
        assert_eq!(other.len(), 2);
        assert!(other.iter().all(|row| row.get("accountKey").is_none()));
        assert!(!serde_json::to_string(&other).unwrap().contains("acct-2"));
        let kept = crate::quota_projection::dedup_channels(suppress_duplicate_codex(
            vec![card("acct-1")],
            &HashSet::new(),
        ));
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0]["channelId"], "codex");
        assert!(kept[0].get("accountKey").is_none());
        assert!(!serde_json::to_string(&kept).unwrap().contains("acct-1"));

        let ids = enabled_chatgpt_accounts(&json!({"channels":[
            {"id":"chatgpt","authMethod":"oauth_chatgpt","oauthConfigured":true,"oauthAccountId":"acct-1","enabled":true},
            {"id":"off","authMethod":"oauth_chatgpt","oauthConfigured":true,"oauthAccountId":"acct-off","enabled":false},
            {"id":"plain","authMethod":"oauth_chatgpt","oauthConfigured":false,"oauthAccountId":"acct-plain"},
            {"id":"grok","authMethod":"oauth_grok","oauthConfigured":true,"oauthAccountId":"acct-grok"}
        ]}));
        assert!(ids.contains("acct-1"));
        assert_eq!(ids.len(), 1);
    }
}

//! The Core owns one accounting query for both presentation hosts. Optional CLI
//! history is collected only after an explicit request, within its format root.
use crate::{CancellationToken, subscription_quota};
use peer_store::{
    usage_accounts::{AccountGeneration, UsageAccounts},
    usage_index::{Filter, Source, UsageIndex},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Query {
    pub schema_version: Option<u32>,
    pub filters: Filter,
    pub local_logs: Vec<Source>,
    pub refresh_subscription: bool,
    pub window: Option<String>,
    pub timezone: Option<String>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnifiedUsageSnapshot {
    schema_version: u8,
    observed_at: String,
    account: Option<AccountGeneration>,
    l1: Value,
    l2: Vec<Value>,
    l3: Value,
    l4: Value,
}
fn unavailable(reason: &str) -> Value {
    json!({"status":"unavailable","missingReason":reason})
}
fn now() -> String {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .expect("utc time")
}
fn layer(index: &mut UsageIndex, root: &Path, kind: Source, q: &Filter) -> Value {
    match index.refresh(root, kind) {
        Ok(coverage) => match index.page(kind, q) {
            Ok(page) => {
                json!({"source":kind,"status":if coverage.partial {"partial"} else {"observed"},
                "coverage":coverage,"observedAt":now(),"page":page,"unit":"tokens"})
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
    let current_budget = channel.as_deref().filter(|_| {
        scoped
            || query.filters.account_scope.is_none()
                && query.filters.account_usage_revision.is_none()
    });
    let (l1,l2,l4)=tokio::task::spawn_blocking({
        let current_budget=current_budget.map(str::to_owned);
        move||{
            let mut index=UsageIndex::open(&home_local).ok();
            let l1=index.as_mut().map_or_else(||unavailable("index_unavailable"),|i|layer(i,&home_local,Source::Peer,&query.filters));
            let mut l2=Vec::new();
            for kind in query.local_logs{
                let os_home=std::env::var_os(if cfg!(windows) {"USERPROFILE"}else{"HOME"}).map(PathBuf::from);
                let observation=match (index.as_mut(),os_home.as_deref()){(Some(i),Some(h))=>layer(i,h,kind,&query.filters),_=>unavailable("log_root_unavailable")};
                l2.push(json!({"source":kind,"observation":observation}));
            }
            let l4=current_budget.as_deref().map_or_else(||unavailable("channel_required"),|id|
                match peer_store::channel_budget::channel_budget(&home_local,id,None){
                    Ok(view)=>json!({"status":"observed","currency":"USD","source":"channel_spend_budget","observedAt":now(),"budget":view}),
                    Err(_)=>unavailable("budget_unavailable")
                });
            (l1,l2,l4)
        }
    }).await.map_err(|_|"usage_index_unavailable")?;
    let mut l3 = unavailable(if query.refresh_subscription {
        "account_unverified"
    } else {
        "refresh_not_requested"
    });
    if let (true, Some(ch), Some(g)) = (
        query.refresh_subscription && scoped,
        channel.as_deref(),
        first.as_ref(),
    ) {
        l3 = match subscription_quota::fetch_subscription_windows(home, ch, cancel).await {
            None => unavailable("subscription_unavailable"),
            Some(windows) if account(ch).ok().flatten().as_ref() == Some(g) => {
                let observed = time::OffsetDateTime::now_utc().unix_timestamp();
                let mut store =
                    UsageAccounts::open(home).map_err(|_| "account_store_unavailable")?;
                let mut facts = Vec::new();
                for window in windows {
                    let prediction = match window.resets_at.as_deref() {
                        Some(reset) => store
                            .subscription_sample(
                                ch,
                                g,
                                &window.window,
                                reset,
                                observed,
                                window.used_percent,
                            )
                            .map_err(|_| "account_changed")?,
                        None => None,
                    };
                    facts.push(
                        json!({"warning":(window.remaining_percent<=15).then_some("low_remaining"),
                        "unit":"percent","window":window,"burnRate":prediction}),
                    );
                }
                json!({"status":"observed","source":"official_subscription","observedAt":observed,"windows":facts})
            }
            Some(_) => unavailable("account_changed"),
        };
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
        account: first,
        l1,
        l2,
        l3,
        l4,
    })
}

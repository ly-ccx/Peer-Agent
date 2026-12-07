use super::{cache::Cache, now, unavailable, vendor};
use crate::{CancellationToken, subscription_quota};
use peer_store::usage_accounts::{AccountGeneration, OfficialSnapshotKey, UsageAccounts};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::LazyLock,
    time::Duration,
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

#[derive(Clone, Hash, PartialEq, Eq)]
struct Key {
    home: PathBuf,
    channel: String,
    scope: String,
    stamp: String,
    revision: String,
    subscription: bool,
    vendor: bool,
}
impl Key {
    fn mode(&self) -> &'static str {
        match (self.subscription, self.vendor) {
            (true, true) => "both",
            (true, false) => "subscription",
            _ => "vendor",
        }
    }
    fn persisted(&self) -> OfficialSnapshotKey<'_> {
        OfficialSnapshotKey {
            channel: &self.channel,
            mode: self.mode(),
            scope: &self.scope,
            revision: &self.revision,
        }
    }

    fn current(&self) -> bool {
        UsageAccounts::source_revision(&self.home).is_ok_and(|stamp| stamp == self.stamp)
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Official {
    pub l3: Value,
    pub vendor: Option<Value>,
    observed: i64,
}

impl Official {
    pub(super) fn unavailable(subscription: &str, vendor: Option<&str>) -> Self {
        Self {
            l3: unavailable(subscription),
            vendor: vendor.map(unavailable),
            observed: OffsetDateTime::now_utc().unix_timestamp(),
        }
    }
    fn success(&self) -> bool {
        self.l3["status"] == "observed"
            || self
                .vendor
                .as_ref()
                .is_some_and(|v| v["status"] == "observed")
    }
    fn fresh_seconds(&self) -> u64 {
        let now = OffsetDateTime::now_utc().unix_timestamp();
        let windows = [&self.l3["windows"], &self.l3["vendor"]["windows"]];
        windows
            .into_iter()
            .filter_map(Value::as_array)
            .flatten()
            .filter_map(|item| {
                let window = item.get("window").unwrap_or(item);
                let at = window
                    .get("resetsAt")
                    .or_else(|| window.get("reset"))?
                    .as_str()?;
                let reset = OffsetDateTime::parse(at, &Rfc3339).ok()?.unix_timestamp();
                Some(reset)
            })
            .chain([self.observed.saturating_add(60)])
            .min()
            .unwrap_or(now)
            .saturating_sub(now)
            .max(0) as u64
    }

    fn stale(&mut self) {
        if self.l3["status"] == "observed" {
            self.l3["freshness"] = json!("stale");
            if let Some(windows) = self.l3["windows"].as_array_mut() {
                for item in windows {
                    if let Some(fields) = item.as_object_mut() {
                        fields.remove("burnRate");
                    }
                }
            }
        }
        if let Some(vendor) = self.vendor.as_mut().filter(|v| v["status"] == "observed") {
            vendor["freshness"] = json!("stale");
        }
    }
}

struct State {
    latest: Official,
    last_success: Option<Official>,
}

static CACHE: LazyLock<Cache<Key, State>> = LazyLock::new(Cache::new);

pub(super) struct Identity {
    pub stamp: String,
    pub generation: Option<AccountGeneration>,
    pub api_binding: bool,
}

pub(super) async fn identity(home: &Path, channel: &str) -> Result<Identity, &'static str> {
    let home = home.to_owned();
    let channel = channel.to_owned();
    tokio::task::spawn_blocking(move || {
        let stamp = UsageAccounts::source_revision(&home).map_err(account_error)?;
        let (generation, api_binding) = UsageAccounts::open(&home)
            .and_then(|mut db| db.snapshot_channel(&home, &channel, &stamp))
            .map_err(account_error)?;
        Ok(Identity {
            stamp,
            generation,
            api_binding,
        })
    })
    .await
    .map_err(|_| "account_state_unavailable")?
}

fn account_error(error: Box<dyn std::error::Error + Send + Sync>) -> &'static str {
    if let Some(error) = error.downcast_ref::<peer_store::StoreError>() {
        return match error {
            peer_store::StoreError::LockBusy => "lock_busy",
            peer_store::StoreError::VersionChanged => "account_changed",
            _ => "account_state_unavailable",
        };
    }
    "account_state_unavailable"
}

pub(super) async fn read(
    home: &Path,
    channel: &str,
    identity: &Identity,
    subscription: bool,
    vendor: bool,
    force: bool,
    cancel: &CancellationToken,
) -> Result<(Official, bool), &'static str> {
    let persist = identity.generation.is_some() || identity.api_binding;
    let (scope, revision) = identity
        .generation
        .as_ref()
        .map(|g| (g.account_scope.clone(), g.account_usage_revision.clone()))
        .unwrap_or_else(|| ("local:credential-binding".into(), identity.stamp.clone()));
    let key = Key {
        home: home.into(),
        channel: channel.into(),
        scope,
        stamp: identity.stamp.clone(),
        revision,
        subscription,
        vendor,
    };
    let seed = if persist && !CACHE.contains(&key) {
        let key = key.clone();
        tokio::task::spawn_blocking(move || {
            let (_, fact) = UsageAccounts::open(&key.home)
                .ok()?
                .official_snapshot(key.persisted())
                .ok()??;
            let value: Official = serde_json::from_value(fact).ok()?;
            Some(State {
                latest: value.clone(),
                last_success: Some(value),
            })
        })
        .await
        .ok()
        .flatten()
    } else {
        None
    };

    let generation = identity.generation.clone();
    let fetch_key = key.clone();
    let operation = cancel.clone();
    let (value, refreshing) = CACHE
        .read(key, force, true, seed, move |previous| async move {
            let latest = refresh(&fetch_key, generation.as_ref(), persist, &operation).await;
            let last_success = if latest.l3["missingReason"] == "account_changed" {
                None
            } else if latest.success() {
                Some(latest.clone())
            } else {
                previous
                    .as_ref()
                    .and_then(|value| value.last_success.clone())
            };
            let seconds = if latest.success() && latest.fresh_seconds() > 0 {
                latest.fresh_seconds()
            } else {
                12
            };
            (
                State {
                    latest,
                    last_success,
                },
                Duration::from_secs(seconds),
            )
        })
        .await?;

    let mut result = value.latest.clone();
    if let Some(stale) = value.last_success.as_ref().filter(|_| !result.success()) {
        let subscription_failure = result.l3["missingReason"].clone();
        let vendor_failure = result.vendor.as_ref().map(|v| v["missingReason"].clone());
        result = stale.clone();
        result.stale();
        if result.l3["status"] == "observed" {
            result.l3["refreshFailure"] = subscription_failure;
        }
        if let (Some(vendor), Some(failure)) = (&mut result.vendor, vendor_failure) {
            vendor["refreshFailure"] = failure;
        }
    }
    if refreshing || result.fresh_seconds() == 0 {
        result.stale();
    }
    Ok((result, refreshing))
}

async fn refresh(
    key: &Key,
    generation: Option<&AccountGeneration>,
    persist: bool,
    cancel: &CancellationToken,
) -> Official {
    let (subscription, vendor) = tokio::join!(
        async {
            if !key.subscription {
                return Err("refresh_not_requested");
            }
            subscription_quota::read_usage_windows(&key.home, &key.channel, &key.stamp, cancel)
                .await
        },
        async {
            if !key.vendor {
                return Err("refresh_not_requested");
            }
            vendor::fetch(&key.home, &key.channel, &key.stamp, cancel).await
        }
    );
    let observed = OffsetDateTime::now_utc().unix_timestamp();
    let at = now();
    let key = key.clone();
    let generation = generation.cloned();
    tokio::task::spawn_blocking(move || {
        if !key.current() || matches!(subscription, Err("account_changed")) || matches!(vendor, Err("account_changed")) {
            return Official::unavailable("account_changed", key.vendor.then_some("account_changed"));
        }
        let mut store = (persist || generation.is_some()).then(|| UsageAccounts::open(&key.home).ok()).flatten();
        let mut l3 = match subscription {
            Err(reason) => unavailable(reason),
            Ok(windows) => {
                let facts: Vec<_> = windows.into_iter().map(|mut window| {
                    window.resets_at = window.resets_at.as_deref().and_then(subscription_quota::normalized_reset);
                    // Account/plan text is unnecessary in the persistent usage projection.
                    window.plan_label = None;
                    let prediction = match (window.resets_at.as_deref(), generation.as_ref(), store.as_mut()) {
                        (Some(reset), Some(g), Some(db)) => db.subscription_sample(
                            &key.channel, g, &window.window, reset, observed, window.used_percent,
                        ).ok().flatten(),
                        _ => None,
                    };
                    json!({"warning":(window.remaining_percent<=15).then_some("low_remaining"),
                        "unit":"percent","window":window,"burnRate":prediction})
                }).collect();
                json!({"status":"observed","source":"official_subscription","freshness":"current","observedAt":observed,"windows":facts})
            }
        };
        let vendor = key.vendor.then(|| match vendor {
            Ok(facts) => {
                if !facts.windows.is_empty() {
                    let windows = json!({"status":"observed","source":"official_api","freshness":"current","observedAt":at,"windows":facts.windows});
                    if l3["status"] == "observed" { l3["vendor"] = windows; } else { l3 = windows; }
                }
                if facts.balances.is_empty() && facts.spend.is_empty() {
                    unavailable("cash_balance_not_provided")
                } else {
                    json!({"source":"official_api","status":"observed","freshness":"current","observedAt":at,"balances":facts.balances,"spend":facts.spend})
                }
            }
            Err(reason) => unavailable(reason),
        });
        let value = Official { l3, vendor, observed };
        if persist && value.success() && let Some(mut store) = store {
            let _ = store.save_official_snapshot(
                &key.home, &key.stamp, key.persisted(), observed, &json!(value));
        }
        value
    }).await.unwrap_or_else(|_| Official::unavailable("account_state_unavailable", None))
}

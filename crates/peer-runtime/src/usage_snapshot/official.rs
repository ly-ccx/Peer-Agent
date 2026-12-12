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
                let window = item
                    .get("window")
                    .filter(|value| value.is_object())
                    .unwrap_or(item);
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

pub(super) fn overlay_cached(mut latest: Official, cached: Option<&Official>) -> Official {
    if latest.l3["missingReason"] == "account_changed" {
        return latest;
    }
    let Some(stale) = cached.filter(|_| !latest.success()) else {
        return latest;
    };
    let subscription_failure = latest.l3["missingReason"].clone();
    let vendor_failure = latest
        .vendor
        .as_ref()
        .map(|value| value["missingReason"].clone());
    latest = stale.clone();
    latest.stale();
    if latest.l3["status"] == "observed" {
        latest.l3["refreshFailure"] = subscription_failure;
    }
    if let (Some(vendor), Some(failure)) = (&mut latest.vendor, vendor_failure) {
        vendor["refreshFailure"] = failure;
    }
    latest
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

    let mut result = overlay_cached(value.latest.clone(), value.last_success.as_ref());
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
            match tokio::time::timeout(
                Duration::from_secs(5),
                subscription_quota::read_usage_windows(&key.home, &key.channel, &key.stamp, cancel),
            )
            .await
            {
                Ok(result) => result,
                Err(_) => Err("timeout"),
            }
        },
        async {
            if !key.vendor {
                return Err("refresh_not_requested");
            }
            match tokio::time::timeout(
                Duration::from_secs(5),
                vendor::fetch(&key.home, &key.channel, &key.stamp, cancel),
            )
            .await
            {
                Ok(result) => result,
                Err(_) => Err("timeout"),
            }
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
            Ok(observation) => {
                let credits = observation.credits;
                let windows = observation.windows;
                let plan = windows.iter().find_map(|window| window.plan_label.clone());
                let channel_id = windows.iter().find_map(|window| window.channel_id.clone());
                let facts: Vec<_> = windows.into_iter().map(|mut window| {
                    window.resets_at = window.resets_at.as_deref().and_then(subscription_quota::normalized_reset);
                    let available = window.available;
                    let prediction = if available {
                        match (window.resets_at.as_deref(), generation.as_ref(), store.as_mut()) {
                            (Some(reset), Some(generation), Some(db)) => db.subscription_sample(
                                &key.channel, generation, &window.window, reset, observed, window.used_percent,
                            ).ok().flatten(),
                            _ => None,
                        }
                    } else {
                        None
                    };
                    let mut projected = json!({
                        "warning": (available && window.remaining_percent <= 15).then_some("low_remaining"),
                        "unit": "percent",
                        "window": window,
                        "burnRate": prediction
                    });
                    if !available && let Some(fields) = projected["window"].as_object_mut() {
                        fields.remove("usedPercent");
                        fields.remove("remainingPercent");
                    }
                    projected
                }).collect();
                let mut observed_layer = json!({
                    "status": "observed",
                    "source": "official_subscription",
                    "sourceKind": "provider",
                    "freshness": "fresh",
                    "observedAt": observed,
                    "windows": facts
                });
                if let Some(plan) = plan {
                    observed_layer["planTier"] = json!(plan);
                }
                if let Some(channel_id) = channel_id {
                    observed_layer["channelId"] = json!(channel_id);
                }
                if let Some(credits) = credits {
                    observed_layer["credits"] = credits;
                }
                observed_layer
            }
        };
        let vendor = key.vendor.then(|| match vendor {
            Ok(facts) => {
                if !facts.windows.is_empty() {
                    let mut windows = json!({
                        "status": "observed",
                        "source": "official_api",
                        "sourceKind": "provider",
                        "freshness": "fresh",
                        "observedAt": at,
                        "channelId": facts.channel_id,
                        "windows": facts.windows
                    });
                    if let Some(plan) = facts.plan_tier.clone() {
                        windows["planTier"] = json!(plan);
                    }
                    if l3["status"] == "observed" { l3["vendor"] = windows; } else { l3 = windows; }
                }
                if facts.balances.is_empty() && facts.spend.is_empty() {
                    unavailable("cash_balance_not_provided")
                } else {
                    let mut balances = json!({
                        "source": "official_api",
                        "sourceKind": "provider",
                        "status": "observed",
                        "freshness": "fresh",
                        "observedAt": at,
                        "channelId": facts.channel_id,
                        "balances": facts.balances,
                        "spend": facts.spend
                    });
                    if let Some(plan) = facts.plan_tier {
                        balances["planTier"] = json!(plan);
                    }
                    balances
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_expiry_keeps_the_last_success_and_marks_it_stale() {
        let cached = Official {
            l3: json!({
                "status": "observed",
                "freshness": "fresh",
                "sourceKind": "provider",
                "channelId": "openai",
                "planTier": "Pro",
                "windows": [{"window": {"id": "weekly", "kind": "weekly", "available": true}}]
            }),
            vendor: None,
            observed: 1,
        };
        let failed = Official {
            l3: unavailable("auth_expired"),
            vendor: None,
            observed: 2,
        };
        let projected = overlay_cached(failed, Some(&cached));
        assert_eq!(projected.l3["freshness"], "stale");
        assert_eq!(projected.l3["refreshFailure"], "auth_expired");
        assert_eq!(projected.l3["planTier"], "Pro");
        assert_eq!(projected.l3["channelId"], "openai");
        let changed = Official {
            l3: unavailable("account_changed"),
            vendor: None,
            observed: 3,
        };
        let kept = overlay_cached(changed, Some(&cached));
        assert_eq!(kept.l3["missingReason"], "account_changed");
        assert_ne!(kept.l3["freshness"], "stale");
    }

    #[test]
    fn flat_vendor_and_nested_oauth_resets_tighten_fresh_seconds() {
        let now = OffsetDateTime::now_utc();
        let now_ms = now.unix_timestamp().saturating_mul(1000);
        let soon = (now + Duration::from_secs(15)).format(&Rfc3339).unwrap();
        let later = (now + Duration::from_secs(3600)).format(&Rfc3339).unwrap();
        let (layer, card) = super::super::project_vendor_layer(
            "glm-coding-plan-cn",
            &json!({
                "code": 200, "success": true,
                "data": {"level": "max", "limits": [
                    {"type":"TOKENS_LIMIT","unit":3,"number":5,"percentage":28,"nextResetTime": soon},
                    {"type":"TOKENS_LIMIT","unit":6,"number":1,"percentage":60,"nextResetTime": later}
                ]}
            }),
            now_ms,
        );
        let windows = card["windows"].as_array().unwrap();
        assert!(windows.iter().all(Value::is_object));
        super::super::assert_projected_window(&windows[0], "5h", "rolling_5h");
        super::super::assert_projected_window(&windows[1], "weekly", "weekly");
        assert_eq!(card["planTier"], "Max");
        assert!(windows[0]["window"].is_string());
        let flat = Official {
            l3: layer,
            vendor: None,
            observed: now.unix_timestamp(),
        };
        let ttl = flat.fresh_seconds();
        assert!(
            (8..40).contains(&ttl),
            "flat GLM window resetsAt should tighten TTL below the 60s cap, got {ttl}"
        );

        let nested = super::super::oauth_window(super::super::OauthWindow {
            provider: "openai",
            auth: "oauth_chatgpt",
            channel: "openai",
            id: "5h",
            kind: "rolling_5h",
            remaining: 40,
            used: 60,
            reset: &soon,
            plan: Some("Plus"),
        });
        let oauth_layer = json!({
            "status": "observed",
            "source": "official_subscription",
            "freshness": "fresh",
            "channelId": "openai",
            "planTier": "Plus",
            "windows": [nested],
        });
        let cards = super::super::provider_quota_cards(&oauth_layer, None, None);
        let window = &cards[0]["windows"][0];
        super::super::assert_projected_window(window, "5h", "rolling_5h");
        assert_eq!(window["remainingPercent"].as_f64(), Some(40.0));
        assert_eq!(window["usedPercent"].as_f64(), Some(60.0));
        let oauth = Official {
            l3: oauth_layer,
            vendor: None,
            observed: now.unix_timestamp(),
        };
        let oauth_ttl = oauth.fresh_seconds();
        assert!(
            (8..40).contains(&oauth_ttl),
            "nested OAuth window resetsAt should tighten TTL, got {oauth_ttl}"
        );

        let grok = super::super::oauth_window(super::super::OauthWindow {
            provider: "grok",
            auth: "oauth_grok",
            channel: "grok",
            id: "weekly",
            kind: "weekly",
            remaining: 64,
            used: 36,
            reset: &soon,
            plan: None,
        });
        let grok_cards = super::super::provider_quota_cards(
            &json!({
                "status": "observed",
                "freshness": "fresh",
                "channelId": "grok",
                "windows": [grok],
            }),
            None,
            None,
        );
        super::super::assert_projected_window(&grok_cards[0]["windows"][0], "weekly", "weekly");
        assert_eq!(
            grok_cards[0]["windows"][0]["remainingPercent"].as_f64(),
            Some(64.0)
        );
        assert_eq!(
            grok_cards[0]["windows"][0]["usedPercent"].as_f64(),
            Some(36.0)
        );
    }
}

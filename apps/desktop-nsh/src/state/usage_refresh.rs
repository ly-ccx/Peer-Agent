//! Official probes are independent of local index repair, daily reads and budgets.
//! Publish per channel, with provider identity and refresh generation fenced.
use super::{PeerRpcClient, RuntimeBridge};
use crate::rpc::{
    apply_channel_budget_response, merge_usage_snapshot,
    usage::{add_official_cards, reconcile_budget_cards},
};
use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

pub(crate) fn start(rpc: PeerRpcClient, bridge: Arc<RuntimeBridge>, force: bool) {
    if bridge.is_embedded_capture() {
        return;
    }
    let generation = bridge.usage_generation.fetch_add(1, Ordering::Relaxed) + 1;
    let snapshot = bridge.snapshot();
    let source = snapshot.edits.source;
    let ticket = snapshot.edits.directory;
    let sync_runtime = snapshot.settings_state.sync_runtime_quotas;
    bridge.update_snapshot(|s| {
        s.usage_state.quota_loading = true;
        s.usage_state.quota_error = false;
        if !sync_runtime {
            s.usage_state
                .channels
                .retain(|ch| ch.runtime_kind == "peer");
        }
        reconcile_budget_cards(&mut s.usage_state, &s.providers);
    });
    let local = bridge.clone();
    let reader = rpc.clone();
    tokio::spawn(async move {
        let (snap, stats, daily) = tokio::join!(
            reader.usage_snapshot_refresh(force),
            reader.usage_stats_refresh(force),
            reader.usage_daily_refresh("1m", force)
        );
        let failed = snap.is_err() || stats.is_err() || daily.is_err();
        local.update_snapshot(|s| {
            if local.usage_generation.load(Ordering::Relaxed) == generation
                && source.valid(&reader, s)
            {
                merge_usage_snapshot(
                    &mut s.usage_state,
                    snap.ok().as_ref(),
                    stats.ok().as_ref(),
                    daily.ok().as_ref(),
                );
                if !s.settings_state.sync_runtime_quotas {
                    s.usage_state
                        .channels
                        .retain(|ch| ch.runtime_kind == "peer");
                }
                s.usage_state.quota_error |= failed;
            }
        });
    });
    tokio::spawn(async move {
        let current = || bridge.usage_generation.load(Ordering::Relaxed) == generation;
        let snap = bridge.snapshot();
        let sync_runtime = snap.settings_state.sync_runtime_quotas;
        let providers = snapshot.providers;
        let mut tasks = tokio::task::JoinSet::new();
        let provider_targets: Vec<Option<crate::rpc::LlmProviderRecord>> = if sync_runtime {
            std::iter::once(None)
                .chain(
                    providers
                        .iter()
                        .filter(|p| !p.group_id.is_empty())
                        .cloned()
                        .map(Some),
                )
                .collect()
        } else {
            providers
                .iter()
                .filter(|p| !p.group_id.is_empty())
                .cloned()
                .map(Some)
                .collect()
        };
        for provider in provider_targets {
            let rpc = rpc.clone();
            tasks.spawn(async move {
                let id = provider.as_ref().map(|p| p.group_id.as_str());
                let mut raw = rpc.usage_official(id, force).await;
                for _ in 0..20 {
                    if !raw
                        .as_ref()
                        .is_ok_and(|v| v.refresh_in_progress == Some(true))
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    raw = rpc.usage_official(id, false).await;
                }
                (provider, raw)
            });
        }
        let mut error = false;
        while let Some(reply) = tasks.join_next().await {
            if !current() {
                return;
            }
            let Ok((provider, Ok(raw))) = reply else {
                error = true;
                continue;
            };
            error |= raw.refresh_in_progress == Some(true);
            bridge.update_snapshot(|s| {
                if current()
                    && source.valid(&rpc, s)
                    && ticket == s.edits.directory
                    && provider.as_ref().is_none_or(|p| {
                        s.providers
                            .iter()
                            .any(|v| v.group_id == p.group_id && v.channel_id == p.channel_id)
                    })
                {
                    if let Some(provider) = provider.as_ref() {
                        add_official_cards(&mut s.usage_state, &raw, Some(provider));
                    } else {
                        crate::rpc::usage::apply_runtime_quotas(
                            &mut s.usage_state,
                            &raw,
                            &s.runtime_directory.configured,
                        );
                    }
                    reconcile_budget_cards(&mut s.usage_state, &s.providers);
                }
            });
        }
        for mut p in providers {
            if !current() {
                return;
            }
            if !p.group_id.is_empty()
                && let Ok(raw) = rpc.usage_channel_budget(&p.group_id).await
            {
                let prior = p.budget_revision.clone();
                apply_channel_budget_response(&mut p, &raw);
                bridge.update_snapshot(|s| {
                    if current()
                        && source.valid(&rpc, s)
                        && ticket == s.edits.directory
                        && let Some(entry) = s.providers.iter_mut().find(|v| {
                            v.id == p.id
                                && v.group_id == p.group_id
                                && v.channel_id == p.channel_id
                                && v.budget_revision == prior
                        })
                    {
                        entry.budget_revision = p.budget_revision;
                        entry.budget_currency = p.budget_currency;
                        entry.monthly_budget_limit = p.monthly_budget_limit;
                        entry.budget_percent_used = p.budget_percent_used;
                        entry.estimated_spend_usd = p.estimated_spend_usd;
                        reconcile_budget_cards(&mut s.usage_state, &s.providers);
                    }
                });
            }
        }
        bridge.update_snapshot(|s| {
            if current() {
                s.usage_state.quota_loading = false;
                s.usage_state.quota_error |= error;
            }
        });
    });
}

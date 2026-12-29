use super::*;
pub(crate) async fn budget(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    edit: ProviderSave,
    group: String,
    amount: String,
    currency: String,
) {
    let Some(old) = &edit.original else { return };
    let lane = rpc.directory.lock().await;
    let valid = |s: &RuntimeSnapshot| {
        edit.current(rpc, bridge, s)
            && old.group == group
            && old.can_budget(s)
            && old
                .catalog
                .as_ref()
                .is_some_and(|c| lane.writable(edit.source.connection, &c.scope))
    };
    let Some(limit) = usd_limit(&amount, &currency) else {
        bridge.update_snapshot(|s| {
            if edit.current(rpc, bridge, s) {
                Writes::finish(s, Outcome::Rejected);
                s.command_error = Some(
                    if s.locale.starts_with("zh") {
                        "请输入大于零的美元金额，最多两位小数"
                    } else {
                        "Enter a positive USD amount with at most two decimal places."
                    }
                    .into(),
                );
            }
        });
        return;
    };
    if !valid(&bridge.snapshot()) {
        edit.finish(rpc, bridge, Outcome::Rejected);
        return;
    }
    let Some(config) = rpc
        .usage_channel_budget(&group)
        .await
        .ok()
        .and_then(|v| serde_json::to_value(v).ok())
        .and_then(|prior| edit_budget(&prior, &old.budget, limit.clone()))
        .filter(|_| valid(&bridge.snapshot()))
    else {
        edit.finish(rpc, bridge, Outcome::Rejected);
        return;
    };
    let saved = match rpc
        .usage_save_channel_budget(&group, &old.budget, config)
        .await
    {
        Ok(value) if !value.revision.is_empty() && value.revision != old.budget => value,
        Err(LocalCoreError::Rpc(e)) if e.code == peer_contract::errors::CODE_UNAUTHORIZED => {
            return edit.deny(rpc, bridge);
        }
        Err(LocalCoreError::Rpc(e)) if matches!(e.code, -32602..=-32600) => {
            return edit.finish(rpc, bridge, Outcome::Rejected);
        }
        _ => return edit.finish(rpc, bridge, Outcome::Unknown),
    };
    if !edit.current(rpc, bridge, &bridge.snapshot()) {
        return;
    }
    let check = rpc.usage_channel_budget(&group).await.ok().filter(|v| {
        v.revision == saved.revision
            && v.config
                .as_ref()
                .is_some_and(|c| c.enabled == Some(true) && c.monthly_limit_usd.is_some())
    });
    let mut confirmed = false;
    bridge.update_snapshot(|s| {
        if !edit.current(rpc, bridge, s) {
            return;
        }
        if let Some(value) = check
            && let Some(row) = s.providers.iter_mut().find(|p| {
                old.matches(p)
                    && (p.budget_revision == old.budget || p.budget_revision == saved.revision)
            })
        {
            let mut verified = row.clone();
            apply_channel_budget_response(&mut verified, &value);
            if verified
                .monthly_budget_limit
                .as_deref()
                .and_then(|v| usd_limit(v, "USD"))
                .as_ref()
                == Some(&limit)
            {
                *row = verified;
                s.edits.directory += 1;
                crate::rpc::usage::reconcile_budget_cards(&mut s.usage_state, &s.providers);
                Writes::finish(s, Outcome::Budget(saved.revision));
                confirmed = true;
                return;
            }
        }
        Writes::finish(s, Outcome::Unknown);
    });
    drop(lane);
    // A budget receipt proves only the amount. Obtain separate conditions
    // for the next model action even if the notification hasn't arrived.
    if confirmed {
        refresh_providers_and_catalog(rpc, bridge).await;
    }
}

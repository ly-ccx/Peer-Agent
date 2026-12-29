//! Classic Usage statistics & cache hit rate RPC handlers (`classic.usage.*`).

use crate::{protocol::RpcError, server::ServerContext};
use peer_runtime::usage_snapshot::{ClassicProjection, Query, snapshot};
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StatsParams {
    #[serde(default)]
    force_refresh: bool,
    runtime_kind: Option<String>,
    #[serde(default)]
    generated_at: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DailyParams {
    #[serde(default)]
    force_refresh: bool,
    runtime_kind: Option<String>,
    #[serde(default)]
    range: Option<String>,
    #[serde(default)]
    now: Option<String>,
    #[serde(default)]
    local_offset_minutes: i32,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DayParams {
    #[serde(default)]
    date: Option<String>,
    #[serde(default)]
    now: Option<String>,
    #[serde(default)]
    local_offset_minutes: i32,
}

async fn project(
    ctx: &ServerContext,
    projection: ClassicProjection,
    force_refresh: bool,
) -> Result<Value, RpcError> {
    let query = Query {
        include_local_ledger: Some(false),
        classic: Some(projection),
        force_refresh,
        ..Query::default()
    };
    snapshot(
        &ctx.config.data_home,
        query,
        &ctx.peer.shutdown_child_token(),
    )
    .await
    .map_err(RpcError::internal_error)?
    .classic
    .ok_or_else(|| RpcError::internal_error("usage_projection_unavailable"))
}

pub async fn handle_stats(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: StatsParams = if params_val.is_null() {
        StatsParams::default()
    } else {
        serde_json::from_value(params_val)
            .map_err(|err| RpcError::invalid_params(format!("Invalid usage.stats params: {err}")))?
    };
    project(
        ctx,
        ClassicProjection::Stats {
            runtime_kind: params.runtime_kind,
            generated_at: params.generated_at,
        },
        params.force_refresh,
    )
    .await
}

pub async fn handle_daily(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: DailyParams = if params_val.is_null() {
        DailyParams::default()
    } else {
        serde_json::from_value(params_val)
            .map_err(|err| RpcError::invalid_params(format!("Invalid usage.daily params: {err}")))?
    };
    project(
        ctx,
        ClassicProjection::Daily {
            runtime_kind: params.runtime_kind,
            range: params.range,
            now: params.now,
            local_offset_minutes: params.local_offset_minutes,
        },
        params.force_refresh,
    )
    .await
}

pub async fn handle_day(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: DayParams = if params_val.is_null() {
        DayParams::default()
    } else {
        serde_json::from_value(params_val)
            .map_err(|err| RpcError::invalid_params(format!("Invalid usage.day params: {err}")))?
    };
    project(
        ctx,
        ClassicProjection::Day {
            date: params.date,
            now: params.now,
            local_offset_minutes: params.local_offset_minutes,
        },
        false,
    )
    .await
}

pub async fn handle_cache_hit_rate(ctx: &ServerContext) -> Result<Value, RpcError> {
    project(ctx, ClassicProjection::CacheHitRate, false).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ChannelBudgetQuery {
    group_id: String,
    now_utc: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ChannelBudgetUpdate {
    group_id: String,
    revision: String,
    config: peer_protocol::ChannelSpendBudgetConfig,
}

pub async fn handle_channel_budget(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let query: ChannelBudgetQuery = serde_json::from_value(params)
        .map_err(|_| RpcError::invalid_params("Invalid channel budget query"))?;
    let snapshot = snapshot(
        &ctx.config.data_home,
        Query {
            budget_at: query.now_utc,
            include_local_ledger: Some(false),
            filters: peer_store::usage_index::Filter {
                group_id: Some(query.group_id),
                ..Default::default()
            },
            ..Default::default()
        },
        &ctx.peer.shutdown_child_token(),
    )
    .await
    .map_err(RpcError::invalid_params)?;
    snapshot.l4.get("budget").cloned().ok_or_else(|| {
        RpcError::invalid_params(
            snapshot.l4["missingReason"]
                .as_str()
                .unwrap_or("channel_budget_unavailable"),
        )
    })
}

pub async fn handle_save_channel_budget(
    ctx: &ServerContext,
    params: Value,
    cancel: &peer_runtime::CancellationToken,
    deadline: std::time::Instant,
) -> Result<Value, RpcError> {
    let update: ChannelBudgetUpdate = serde_json::from_value(params)
        .map_err(|_| RpcError::invalid_params("Invalid channel budget update"))?;
    let (saved, changed) = ctx.dedicated_directory_edit(crate::server::DedicatedEdit::ChannelBudget, cancel, deadline, |snap| {
        peer_store::channel_budget::plan_channel_budget(
            snap,
            &update.group_id,
            &update.revision,
            update.config,
        )
        .map_err(|err| RpcError::invalid_params(err.code()))
    })?;
    // This commit also invalidates all directory conditions. Publish the
    // invalidation only after the original transaction has been read back.
    if changed {
        super::classic_llm::notify_providers_changed(ctx, "channel_budget", None).await;
    }
    let revision = saved.source_revision;
    Ok(serde_json::json!({ "revision": revision }))
}

//! Classic LLM configuration, OAuth, model catalog, account usage/quota,
//! connectivity test, one-shot completion/inference, and token counting RPC handlers (`classic.llm.*`).

use crate::{classic, protocol::RpcError, server::ServerContext};
use peer_runtime::{
    model::LiveHistory,
    model_catalog::load as load_model_catalog,
    model_config::{account_usage, catalog_data, connectivity, crud, models_catalog},
    subscription_quota::{fetch_subscription_quota, supports_subscription_quota},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Instant;

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CompleteParams {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    prompt: String,
    #[serde(default)]
    max_tokens: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct QuotaParams {
    id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AccountUsageParams {
    id: String,
    #[serde(default)]
    force: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IdParams {
    id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GroupIdParams {
    group_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateProviderParams {
    id: String,
    patch: Value,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddModelParams {
    group_id: String,
    #[serde(default)]
    patch: Value,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelsListParams {
    id: String,
    #[serde(default)]
    force: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OAuthCancelParams {
    #[serde(default)]
    session_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InferParams {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    system: String,
    #[serde(default)]
    messages: Vec<Value>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    max_output_tokens: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CountTokensParams {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    system: String,
    #[serde(default)]
    messages: Vec<Value>,
    #[serde(default)]
    tools: Option<Value>,
    #[serde(default)]
    effort: Option<String>,
}

fn map_crud_error(err: String) -> RpcError {
    if err.contains("MODEL_TARGET_CHANGED")
        || err.contains("not found")
        || err.contains("required")
        || err.contains("invalid")
        || err.contains("unsupported")
        || err.contains("OAUTH_SESSION_NOT_CONNECTED")
    {
        RpcError::invalid_params(err)
    } else {
        RpcError::internal_error(err)
    }
}

async fn notify_providers_changed(ctx: &ServerContext, reason: &str, id: Option<&str>) {
    let payload = peer_contract::events::ProvidersChanged {
        reason: reason.into(),
        id: id.map(str::to_owned),
        provider_id: None,
        updated: None,
        refreshed: None,
    };
    let _ = ctx
        .hub()
        .emit::<peer_contract::registry::LlmProvidersChanged>(payload)
        .await;
}

pub fn handle_channels_list() -> Result<Value, RpcError> {
    Ok(Value::Array(catalog_data::channels_list()))
}

pub fn handle_service_templates_list() -> Result<Value, RpcError> {
    Ok(Value::Array(catalog_data::service_templates_list()))
}

pub async fn handle_local_probe(ctx: &ServerContext) -> Result<Value, RpcError> {
    let cancel = ctx.peer.shutdown_child_token();
    let result = peer_runtime::model_config::local_ollama::probe_local_ollama(&cancel).await;
    serde_json::to_value(result)
        .map_err(|e| RpcError::internal_error(format!("serialize local ollama probe: {e}")))
}

/// Pure lock-free read snapshot of all configured providers.
/// Triggers single-flight background OAuth silent refresh & pricing backfill without blocking.
pub fn handle_providers_list(ctx: &ServerContext) -> Result<Value, RpcError> {
    ctx.llm().schedule_oauth_refresh(
        ctx.config.data_home.clone(),
        ctx.hub().clone(),
        ctx.shutdown_token(),
    );
    ctx.llm().schedule_pricing_backfill(
        ctx.config.data_home.clone(),
        ctx.hub().clone(),
        ctx.shutdown_token(),
    );
    let providers = crud::list_providers(&ctx.config.data_home).map_err(map_crud_error)?;
    Ok(Value::Array(providers))
}

/// Pure lock-free read snapshot of channel groups.
/// Triggers single-flight background OAuth silent refresh without blocking.
pub fn handle_providers_groups(ctx: &ServerContext) -> Result<Value, RpcError> {
    ctx.llm().schedule_oauth_refresh(
        ctx.config.data_home.clone(),
        ctx.hub().clone(),
        ctx.shutdown_token(),
    );
    let groups = crud::list_groups(&ctx.config.data_home).map_err(map_crud_error)?;
    Ok(Value::Array(groups))
}

pub async fn handle_providers_add(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    if !params.is_object() {
        return Err(RpcError::invalid_params("provider config object required"));
    }
    let cancel = ctx.peer.shutdown_child_token();
    let provider = crud::add_provider(&ctx.config.data_home, &params, &cancel)
        .await
        .map_err(map_crud_error)?;
    notify_providers_changed(ctx, "add", provider["id"].as_str()).await;
    Ok(provider)
}

pub fn handle_directory(ctx: &ServerContext) -> Result<Value, RpcError> {
    let (mut result, revision) =
        crud::edit_directory(&ctx.config.data_home, ctx.edit_scope).map_err(map_crud_error)?;
    result["routingRevision"] = json!(crate::model_routing_rpc::edit_revision(ctx, &revision)?);
    Ok(result)
}
pub async fn handle_apply(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let input: peer_contract::params::ProviderChanges = serde_json::from_value(params)
        .map_err(|_| RpcError::invalid_params("INVALID_PROVIDER_EDIT"))?;
    let mut patch = json!({});
    if let Some(name) = input.name {
        patch["name"] = json!(name);
    }
    if let Some(url) = input.base_url {
        patch["baseUrl"] = json!(url);
    }
    if let Some(key) = input.api_key {
        patch["apiKey"] = json!(key);
    }
    if patch == json!({}) {
        return Err(RpcError::invalid_params("EMPTY_PROVIDER_EDIT"));
    }
    let sel = input.selection;
    let guard = crud::EditCondition {
        scope: ctx.edit_scope,
        group_id: &sel.group_id,
        expected: &sel.expected,
    };
    let result = crud::update_provider_checked(
        &ctx.config.data_home,
        &sel.id,
        &patch,
        &ctx.peer.shutdown_child_token(),
        Some(guard),
    )
    .await
    .map_err(map_crud_error)?;
    notify_providers_changed(ctx, "update", Some(&sel.id)).await;
    Ok(result)
}

pub async fn handle_providers_update(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: UpdateProviderParams = serde_json::from_value(params_val).map_err(|err| {
        RpcError::invalid_params(format!("Invalid llm.providers.update params: {err}"))
    })?;
    let cancel = ctx.peer.shutdown_child_token();
    if params.patch.get("baseUrl").is_some() || params.patch.get("name").is_some() {
        return Err(RpcError::invalid_request("CONDITIONAL_EDIT_REQUIRED"));
    }
    let provider = crud::update_provider(&ctx.config.data_home, &params.id, &params.patch, &cancel)
        .await
        .map_err(map_crud_error)?;
    notify_providers_changed(ctx, "update", Some(&params.id)).await;
    Ok(provider)
}

pub async fn handle_providers_duplicate(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: IdParams = serde_json::from_value(params_val).map_err(|err| {
        RpcError::invalid_params(format!("Invalid llm.providers.duplicate params: {err}"))
    })?;
    let cancel = ctx.peer.shutdown_child_token();
    let providers = crud::duplicate_provider(&ctx.config.data_home, &params.id, &cancel)
        .await
        .map_err(map_crud_error)?;
    notify_providers_changed(ctx, "duplicate", Some(&params.id)).await;
    Ok(Value::Array(providers))
}

pub async fn handle_providers_add_model(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: AddModelParams = serde_json::from_value(params_val).map_err(|err| {
        RpcError::invalid_params(format!("Invalid llm.providers.add_model params: {err}"))
    })?;
    let cancel = ctx.peer.shutdown_child_token();
    let providers = crud::add_model(
        &ctx.config.data_home,
        &params.group_id,
        &params.patch,
        &cancel,
    )
    .await
    .map_err(map_crud_error)?;
    notify_providers_changed(ctx, "add_model", Some(&params.group_id)).await;
    Ok(Value::Array(providers))
}

pub async fn handle_providers_duplicate_model(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: IdParams = serde_json::from_value(params_val).map_err(|err| {
        RpcError::invalid_params(format!(
            "Invalid llm.providers.duplicate_model params: {err}"
        ))
    })?;
    let cancel = ctx.peer.shutdown_child_token();
    let providers = crud::duplicate_model(&ctx.config.data_home, &params.id, &cancel)
        .await
        .map_err(map_crud_error)?;
    notify_providers_changed(ctx, "duplicate_model", Some(&params.id)).await;
    Ok(Value::Array(providers))
}

pub async fn handle_providers_remove(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: IdParams = serde_json::from_value(params_val).map_err(|err| {
        RpcError::invalid_params(format!("Invalid llm.providers.remove params: {err}"))
    })?;
    let cancel = ctx.peer.shutdown_child_token();
    let providers = crud::remove_provider(&ctx.config.data_home, &params.id, &cancel)
        .await
        .map_err(map_crud_error)?;
    notify_providers_changed(ctx, "remove", Some(&params.id)).await;
    Ok(Value::Array(providers))
}

pub async fn handle_providers_remove_group(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: GroupIdParams = serde_json::from_value(params_val).map_err(|err| {
        RpcError::invalid_params(format!("Invalid llm.providers.remove_group params: {err}"))
    })?;
    let cancel = ctx.peer.shutdown_child_token();
    let providers = crud::remove_group(&ctx.config.data_home, &params.group_id, &cancel)
        .await
        .map_err(map_crud_error)?;
    notify_providers_changed(ctx, "remove_group", Some(&params.group_id)).await;
    Ok(Value::Array(providers))
}

pub async fn handle_providers_set_default(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: peer_contract::params::ProviderSelection = serde_json::from_value(params_val)
        .map_err(|_| RpcError::invalid_params("INVALID_PROVIDER_SELECTION"))?;
    let condition = crud::EditCondition {
        scope: ctx.edit_scope,
        group_id: &params.group_id,
        expected: &params.expected,
    };
    let providers = crud::set_default_checked(
        &ctx.config.data_home,
        &params.id,
        &ctx.peer.shutdown_child_token(),
        Some(condition),
    )
    .await
    .map_err(map_crud_error)?;
    let selected = providers
        .iter()
        .find(|p| p["id"].as_str() == Some(params.id.as_str()));
    let _ = crate::diagnostics_rpc::record_prompt_snapshot(
        &ctx.config.data_home,
        crate::diagnostics_rpc::PromptRecordInput {
            conversation_id: None,
            stream_id: None,
            workspace_path: None,
            provider: selected.and_then(|p| p["provider"].as_str().map(str::to_owned)),
            provider_id: Some(params.id.clone()),
            model: selected.and_then(|p| p["model"].as_str().map(str::to_owned)),
            mode: Some("chat".to_owned()),
            effort: None,
            baseline_reason: Some("model_switch".to_owned()),
            context_epoch_id: None,
            rendered_text: None,
            section_refs: vec!["model_switch".to_owned()],
            context_payload: None,
        },
    );
    notify_providers_changed(ctx, "set_default", Some(&params.id)).await;
    Ok(Value::Array(providers))
}

pub async fn handle_providers_test(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: IdParams = serde_json::from_value(params_val).map_err(|err| {
        RpcError::invalid_params(format!("Invalid llm.providers.test params: {err}"))
    })?;
    let cancel = ctx.peer.shutdown_child_token();
    let result = connectivity::test_connection(&ctx.config.data_home, &params.id, &cancel)
        .await
        .map_err(map_crud_error)?;
    notify_providers_changed(ctx, "test", Some(&params.id)).await;
    Ok(result)
}

pub async fn handle_models_list(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: ModelsListParams = serde_json::from_value(params_val).map_err(|err| {
        RpcError::invalid_params(format!("Invalid llm.models.list params: {err}"))
    })?;
    let cancel = ctx.peer.shutdown_child_token();
    Ok(models_catalog::list_models(&ctx.config.data_home, &params.id, params.force, &cancel).await)
}

pub async fn handle_models_fetch(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let cancel = ctx.peer.shutdown_child_token();
    Ok(models_catalog::fetch_models(&ctx.config.data_home, &params, &cancel).await)
}

pub async fn handle_pricing_backfill(ctx: &ServerContext) -> Result<Value, RpcError> {
    let cancel = ctx.peer.shutdown_child_token();
    let result = models_catalog::backfill_missing_pricing(&ctx.config.data_home, &cancel)
        .await
        .map_err(map_crud_error)?;
    if result.get("updated").and_then(Value::as_u64).unwrap_or(0) > 0 {
        notify_providers_changed(ctx, "pricing_backfill", None).await;
    }
    Ok(result)
}

pub async fn handle_account_usage(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: AccountUsageParams = serde_json::from_value(params_val).map_err(|err| {
        RpcError::invalid_params(format!("Invalid llm.account_usage params: {err}"))
    })?;
    let cancel = ctx.peer.shutdown_child_token();
    Ok(
        account_usage::fetch_account_usage(
            &ctx.config.data_home,
            &params.id,
            params.force,
            &cancel,
        )
        .await,
    )
}

pub async fn handle_oauth_start(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    ctx.llm()
        .start_oauth(
            ctx.config.data_home.clone(),
            ctx.hub().clone(),
            ctx.shutdown_token(),
            params,
        )
        .await
}

pub async fn handle_oauth_cancel(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: OAuthCancelParams = if params_val.is_null() {
        OAuthCancelParams::default()
    } else {
        serde_json::from_value(params_val).map_err(|err| {
            RpcError::invalid_params(format!("Invalid llm.oauth.cancel params: {err}"))
        })?
    };
    Ok(ctx.llm().cancel_oauth(params.session_id.as_deref()).await)
}

pub fn handle_oauth_pending(ctx: &ServerContext) -> Result<Value, RpcError> {
    Ok(ctx.llm().pending_oauth())
}

pub async fn handle_infer(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: InferParams = if params_val.is_null() {
        InferParams::default()
    } else {
        serde_json::from_value(params_val)
            .map_err(|err| RpcError::invalid_params(format!("Invalid llm.infer params: {err}")))?
    };
    let _ = params.max_output_tokens;
    let cancel = ctx.peer.shutdown_child_token();
    let loader = ctx.config.model_loader.clone();
    let data_home = ctx.config.data_home.clone();
    let provider_id = params.id.filter(|s| !s.trim().is_empty());

    let resolved = match loader {
        Some(custom) => custom(data_home, provider_id, params.effort, false, cancel.clone()).await,
        None => {
            classic::resolve_default_model(
                data_home,
                provider_id,
                params.effort,
                false,
                cancel.clone(),
            )
            .await
        }
    };
    let resolved = match resolved {
        Ok(model) => model,
        Err(err) => {
            return Ok(json!({
                "ok": false,
                "content": "",
                "toolCalls": [],
                "usage": Value::Null,
                "error": err.message,
            }));
        }
    };

    let mut system_parts = Vec::new();
    if !params.system.trim().is_empty() {
        system_parts.push(params.system);
    }
    let mut non_system_messages = Vec::new();
    for msg in params.messages {
        if msg.get("role").and_then(Value::as_str) == Some("system") {
            if let Some(text) = msg.get("content").and_then(Value::as_str)
                && !text.trim().is_empty()
            {
                system_parts.push(text.to_owned());
            }
        } else {
            non_system_messages.push(msg);
        }
    }
    let system_prompt = system_parts.join("\n\n");
    let history = json!({ "messages": non_system_messages });
    let tools = json!([]);
    match resolved
        .model
        .turn(&system_prompt, &history, &tools, &cancel)
        .await
    {
        Ok(turn) => Ok(json!({
            "ok": turn.calls.is_empty(),
            "content": turn.content,
            "toolCalls": [],
            "usage": turn.usage,
        })),
        Err(err) => Ok(json!({
            "ok": false,
            "content": "",
            "toolCalls": [],
            "usage": Value::Null,
            "error": err.code,
        })),
    }
}

pub async fn handle_count_tokens(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: CountTokensParams = if params_val.is_null() {
        CountTokensParams::default()
    } else {
        serde_json::from_value(params_val).map_err(|err| {
            RpcError::invalid_params(format!("Invalid llm.countTokens params: {err}"))
        })?
    };
    let cancel = ctx.peer.shutdown_child_token();
    let loader = ctx.config.model_loader.clone();
    let data_home = ctx.config.data_home.clone();
    let provider_id = params.id.filter(|s| !s.trim().is_empty());

    let resolved = match loader {
        Some(custom) => custom(data_home, provider_id, params.effort, false, cancel.clone()).await,
        None => {
            classic::resolve_default_model(
                data_home,
                provider_id,
                params.effort,
                false,
                cancel.clone(),
            )
            .await
        }
    };
    let resolved = match resolved {
        Ok(model) => model,
        Err(err) => {
            return Ok(json!({
                "supported": false,
                "inputTokens": Value::Null,
                "error": err.message,
            }));
        }
    };
    if !resolved.model.supports_input_count() {
        return Ok(json!({
            "supported": false,
            "inputTokens": Value::Null,
        }));
    }
    let non_system: Vec<Value> = params
        .messages
        .into_iter()
        .filter(|m| m.get("role").and_then(Value::as_str) != Some("system"))
        .collect();
    let history = json!({ "messages": non_system });
    let tools = params.tools.unwrap_or_else(|| json!([]));
    let live = LiveHistory::default();
    let prepared = match resolved
        .model
        .prepare_request(&params.system, &history, &tools, &live)
    {
        Ok(p) => p,
        Err(err) => {
            return Ok(json!({
                "supported": true,
                "inputTokens": Value::Null,
                "error": err.code,
            }));
        }
    };
    match prepared.count_input_tokens(&cancel).await {
        Ok(Some(count)) => Ok(json!({
            "supported": true,
            "inputTokens": count.input_tokens,
            "source": count.source,
            "requestFingerprint": count.request_fingerprint,
        })),
        Ok(None) => Ok(json!({
            "supported": false,
            "inputTokens": Value::Null,
        })),
        Err(err) => Ok(json!({
            "supported": true,
            "inputTokens": Value::Null,
            "error": err.code,
        })),
    }
}

pub fn handle_catalog(ctx: &ServerContext) -> Result<Value, RpcError> {
    let entries = load_model_catalog(Some(&ctx.config.data_home))
        .map_err(|err| RpcError::internal_error(err.code))?;
    serde_json::to_value(entries).map_err(|err| RpcError::internal_error(err.to_string()))
}

pub async fn handle_complete(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: CompleteParams = if params_val.is_null() {
        CompleteParams::default()
    } else {
        serde_json::from_value(params_val).map_err(|err| {
            RpcError::invalid_params(format!("Invalid llm.complete params: {err}"))
        })?
    };
    let prompt = params.prompt.trim();
    if prompt.is_empty() {
        return Ok(json!({
            "success": false,
            "error": "Prompt required",
            "text": "",
        }));
    }
    let _ = params.max_tokens;

    let cancel = ctx.peer.shutdown_child_token();
    let started = Instant::now();
    let loader = ctx.config.model_loader.clone();
    let data_home = ctx.config.data_home.clone();
    let provider_id = params.id.filter(|s| !s.trim().is_empty());

    let resolved = match loader {
        Some(custom) => custom(data_home, provider_id, None, false, cancel.clone()).await,
        None => {
            classic::resolve_default_model(data_home, provider_id, None, false, cancel.clone())
                .await
        }
    };
    let resolved = match resolved {
        Ok(model) => model,
        Err(err) => {
            return Ok(json!({
                "success": false,
                "error": err.message,
                "text": "",
                "latencyMs": u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            }));
        }
    };

    let history = json!({
        "messages": [
            { "role": "user", "content": prompt }
        ]
    });
    let tools = json!([]);
    match resolved.model.turn("", &history, &tools, &cancel).await {
        Ok(turn) => Ok(json!({
            "success": true,
            "text": turn.content.trim(),
            "latencyMs": u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        })),
        Err(err) => Ok(json!({
            "success": false,
            "error": err.code,
            "text": "",
            "latencyMs": u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        })),
    }
}

pub async fn handle_quota(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: QuotaParams = serde_json::from_value(params_val)
        .map_err(|err| RpcError::invalid_params(format!("Invalid llm.quota params: {err}")))?;
    let provider_id = params.id.trim();
    if provider_id.is_empty() {
        return Err(RpcError::invalid_params("id must not be empty"));
    }
    let supported = supports_subscription_quota(&ctx.config.data_home, provider_id);
    if !supported {
        return Ok(json!({
            "supported": false,
            "snapshot": Value::Null,
        }));
    }
    let cancel = ctx.peer.shutdown_child_token();
    let snapshot = fetch_subscription_quota(&ctx.config.data_home, provider_id, &cancel).await;
    Ok(json!({
        "supported": true,
        "snapshot": snapshot.map(|s| json!({
            "providerId": s.provider_id,
            "authMethod": s.auth_method,
            "remainingPercent": s.remaining_percent,
            "usedPercent": s.used_percent,
            "planLabel": s.plan_label,
            "resetsAt": s.resets_at,
        })).unwrap_or(Value::Null),
    }))
}

pub async fn handle_subscription_models(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let request: peer_protocol::subscription_catalog::Request = serde_json::from_value(params)
        .map_err(|_| {
            RpcError::invalid_params("invalid subscription catalog request".to_string())
        })?;
    if request.invalidate {
        peer_runtime::subscription_catalog::clear(&ctx.config.data_home, &request.id);
        return Ok(json!({"success":true}));
    }
    match peer_runtime::subscription_catalog::list(
        &ctx.config.data_home,
        &request.id,
        request.force,
        &ctx.peer.shutdown_child_token(),
    )
    .await
    {
        Ok(response) => Ok(json!(response)),
        Err(e) => Ok(json!({"success":false,"models":[],"error":e.code})),
    }
}

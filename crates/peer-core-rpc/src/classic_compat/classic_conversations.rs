//! Classic Conversations RPC domain handlers (`classic.conversations.*`,
//! `classic.chat.context_restored`, `conversation.browser_partition`).

use crate::{classic, protocol::RpcError, server::ServerContext};
use chrono::Utc;
use peer_project_agent::BotProfileStore;
use peer_runtime::{
    canonical_history::project_history,
    context_accounting::ContextCapacity,
    model::LiveHistory,
    model_config::crud::list_providers,
    providers::{ProviderRegistry, RuntimeMode},
    system_context::{
        ConversationContext, assemble_conversation_context, instructions::ProjectInstructions,
    },
};
use peer_store::{
    ConversationListQuery, ConversationSearchQuery, ConversationStore, GoalStore, McpRegistryStore,
    StoreError, ToolArtifactStore, delete_session,
};
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    path::Path,
    sync::LazyLock,
    time::{SystemTime, UNIX_EPOCH},
};

static CONTEXT_ACCOUNTING_TRIGGER_RATIO: LazyLock<f64> = LazyLock::new(|| {
    let raw: Value = serde_json::from_str(include_str!(
        "../../../../packages/protocol/contracts/native-cli/context-accounting-config.json"
    ))
    .expect("context accounting config contract");
    raw["triggerRatio"].as_f64().unwrap_or(0.85)
});

const VALID_EFFORTS: &[&str] = &["off", "low", "default", "medium", "high", "xhigh", "max"];
const SAFE_INTEGER: u64 = 9_007_199_254_740_991;

fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Ok(Some(Option::<T>::deserialize(deserializer)?))
}

fn map_store_error(err: StoreError) -> RpcError {
    match err {
        StoreError::InvalidInput
        | StoreError::ExecutionBusy
        | StoreError::StreamStateInvalid
        | StoreError::GoalChanged => RpcError::invalid_params(err.code()),
        StoreError::NotFound => RpcError::invalid_params("conversation_not_found"),
        _ => RpcError::internal_error(err.code()),
    }
}

fn parse_string_or_array(val: Option<&Value>) -> Option<Vec<String>> {
    let v = val.filter(|v| !v.is_null())?;
    if let Some(s) = v.as_str() {
        return Some(vec![s.to_owned()]);
    }
    if let Some(arr) = v.as_array() {
        return Some(
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
        );
    }
    None
}

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

pub(crate) async fn emit_conversation_changed(
    ctx: &ServerContext,
    conversation_id: &str,
    workspace_path: Option<&str>,
    change_type: &str,
) {
    let epoch_ms = now_epoch_ms();
    let payload = peer_contract::events::ClassicChange {
        conversation_id: conversation_id.into(),
        change_type: change_type.into(),
        revision: format!("{epoch_ms}-{}", uuid::Uuid::new_v4()),
        writer_pid: std::process::id(),
        changed_at: Utc::now().to_rfc3339(),
        workspace_path: workspace_path.map(str::to_owned),
    };
    let _ = ctx
        .peer
        .emit::<peer_contract::registry::ClassicConversationsChanged>(payload)
        .await;
    if matches!(
        change_type,
        "created" | "archived" | "restored" | "deleted" | "metadata-updated"
    ) {
        crate::task_overview_rpc::emit_changed(
            ctx,
            change_type,
            peer_contract::events::TaskChanged {
                conversation_id: Some(conversation_id.into()),
                ..Default::default()
            },
        )
        .await;
    }
}

fn workspace_path_of(meta: &Value) -> Option<&str> {
    meta.get("workspacePath")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

fn reproject_context_accounting_window(snapshot: &Value, context_window: u64) -> Option<Value> {
    if snapshot["version"].as_u64() != Some(1)
        || context_window == 0
        || context_window > SAFE_INTEGER
    {
        return None;
    }
    if snapshot["contextWindow"].as_u64() == Some(context_window) {
        return None;
    }
    let reserve = snapshot["contextWindow"]
        .as_u64()
        .zip(snapshot["inputBudget"].as_u64())
        .map(|(old_w, old_budget)| old_w.saturating_sub(old_budget))
        .unwrap_or(0);
    let input_budget = context_window.saturating_sub(reserve).max(1);
    let threshold = ((input_budget as f64) * *CONTEXT_ACCOUNTING_TRIGGER_RATIO).floor() as u64;
    let percent = snapshot["authoritativeInputTokens"]
        .as_u64()
        .map(|tokens| ((tokens as f64 / context_window as f64) * 100.0).round() as u64)
        .map(|pct| pct.min(100));
    let mut next = snapshot.clone();
    next["contextWindow"] = json!(context_window);
    next["inputBudget"] = json!(input_budget);
    next["compactionThresholdTokens"] = json!(threshold);
    next["percent"] = percent.map_or(Value::Null, |p| json!(p));
    Some(next)
}

fn project_conversation_window_page(data_home: &Path, page: &mut Value) {
    let Some(meta) = page.get_mut("meta").and_then(Value::as_object_mut) else {
        return;
    };
    let conv_id = meta
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let role = meta
        .get("role")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let workspace_id = meta
        .get("workspaceId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let session_id = meta
        .get("delegation")
        .and_then(|d| d.get("sessionId"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    if role == "work_session"
        && let Some(session_id) = session_id
        && !conv_id.is_empty()
    {
        let goal_store = GoalStore::new(data_home);
        if let Ok(entries) = goal_store.index_entries() {
            for entry in entries {
                if entry["conversationId"].as_str() != Some(conv_id.as_str()) {
                    continue;
                }
                let Some(plan_id) = entry["planId"].as_str() else {
                    continue;
                };
                let Ok(Some(plan)) = goal_store.read_plan_snapshot(plan_id) else {
                    continue;
                };
                let origin = &plan["delegationOrigin"];
                if plan["conversationId"].as_str() != Some(conv_id.as_str())
                    || origin["sessionId"].as_str() != Some(session_id.as_str())
                    || origin["workspaceId"].as_str() != workspace_id.as_deref()
                {
                    continue;
                }
                let worker = &origin["modelSelection"]["worker"];
                if let Some(mp) = worker["modelProviderId"].as_str().filter(|s| !s.is_empty()) {
                    let effort = worker["reasoningEffort"]
                        .as_str()
                        .filter(|e| VALID_EFFORTS.contains(e))
                        .unwrap_or("default");
                    meta.insert("modelProviderId".into(), json!(mp));
                    meta.insert("effort".into(), json!(effort));
                }
                break;
            }
        }
    }

    let needs_reproject = meta
        .get("contextSnapshot")
        .and_then(|v| v.get("version"))
        .and_then(Value::as_u64)
        == Some(1);
    if !needs_reproject {
        return;
    }
    let bound_id = meta
        .get("modelProviderId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if let Ok(providers) = list_providers(data_home) {
        let provider = bound_id
            .as_deref()
            .and_then(|id| providers.iter().find(|p| p["id"].as_str() == Some(id)))
            .or_else(|| {
                providers
                    .iter()
                    .find(|p| p["isDefault"].as_bool() == Some(true))
            })
            .or_else(|| providers.first());
        if let Some(window) = provider
            .and_then(|p| p["contextWindow"].as_u64())
            .filter(|&w| w > 0)
            && let Some(snapshot) = meta.get("contextSnapshot")
            && let Some(reprojected) = reproject_context_accounting_window(snapshot, window)
        {
            meta.insert("contextSnapshot".into(), reprojected);
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListParams {
    #[serde(default, deserialize_with = "deserialize_double_option")]
    workspace_path: Option<Option<String>>,
    #[serde(default)]
    status: Option<Value>,
    #[serde(default)]
    roles: Option<Vec<String>>,
    #[serde(default)]
    include_message_count: Option<bool>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(default)]
    paginated: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchParams {
    #[serde(default)]
    query: String,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    workspace_path: Option<Option<String>>,
    #[serde(default)]
    status: Option<Value>,
    #[serde(default)]
    roles: Option<Vec<String>>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    include_workspace_name_match: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IdParams {
    id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GetParams {
    id: String,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    before: Option<String>,
    #[serde(default)]
    full: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateTitleParams {
    id: String,
    title: String,
    #[serde(default)]
    source: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateModeParams {
    id: String,
    mode: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateFastModeParams {
    id: String,
    #[serde(default)]
    fast_mode: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateIsolationParams {
    id: String,
    preferred_execution_isolation: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateModelEffortParams {
    id: String,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    model_provider_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    model: Option<Option<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AppendMessageParams {
    id: String,
    message: Value,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateLastMessageParams {
    id: String,
    content: Value,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReplaceMessagesParams {
    id: String,
    messages: Vec<Value>,
    #[serde(default)]
    allow_empty: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReorderPinnedParams {
    #[serde(default)]
    ids: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AutoArchiveParams {
    #[serde(default)]
    before: String,
    #[serde(default)]
    exclude_ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddUsageParams {
    id: String,
    #[serde(default)]
    usage: Value,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BrowserPartitionParams {
    #[serde(default)]
    conversation_id: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ContextRestoredParams {
    #[serde(default)]
    conversation_id: String,
    #[serde(default)]
    model_provider_id: Option<String>,
}

pub fn handle_list(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: ListParams = if params_val.is_null() {
        ListParams::default()
    } else {
        serde_json::from_value(params_val)
            .map_err(|err| RpcError::invalid_params(format!("Invalid list params: {err}")))?
    };
    let query = ConversationListQuery {
        workspace_path: params.workspace_path,
        statuses: parse_string_or_array(params.status.as_ref()),
        roles: params.roles,
        include_message_count: params.include_message_count.unwrap_or(true),
        limit: params.limit,
        cursor: params.cursor,
        paginated: params.paginated,
    };
    ConversationStore::new(&ctx.config.data_home)
        .list_conversations_view(&query)
        .map_err(map_store_error)
}

pub fn handle_search(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: SearchParams = if params_val.is_null() {
        SearchParams::default()
    } else {
        serde_json::from_value(params_val)
            .map_err(|err| RpcError::invalid_params(format!("Invalid search params: {err}")))?
    };
    let statuses = if let Some(ref raw) = params.status {
        if raw.is_null() {
            None
        } else {
            parse_string_or_array(Some(raw))
        }
    } else {
        Some(vec!["active".to_owned()])
    };
    let query = ConversationSearchQuery {
        query: params.query,
        workspace_path: params.workspace_path,
        statuses,
        roles: params.roles,
        limit: params.limit.unwrap_or(50),
        include_workspace_name_match: params.include_workspace_name_match,
    };
    let items = ConversationStore::new(&ctx.config.data_home)
        .search_conversations(&query)
        .map_err(map_store_error)?;
    Ok(Value::Array(items))
}

pub async fn handle_create(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let payload = if params_val.is_null() {
        json!({})
    } else if params_val.is_object() {
        params_val
    } else {
        return Err(RpcError::invalid_params(
            "Invalid classic.conversations.create params",
        ));
    };
    let created = ConversationStore::new(&ctx.config.data_home)
        .create_classic_conversation(&payload)
        .map_err(map_store_error)?;
    if let Some(id) = created["id"].as_str() {
        emit_conversation_changed(ctx, id, workspace_path_of(&created), "created").await;
    }
    Ok(created)
}

pub fn handle_get(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: GetParams = serde_json::from_value(params_val)
        .map_err(|err| RpcError::invalid_params(format!("Invalid get params: {err}")))?;
    let mut page = ConversationStore::new(&ctx.config.data_home)
        .read_public_conversation_window(
            &params.id,
            params.limit,
            params.before.as_deref(),
            params.full,
        )
        .map_err(map_store_error)?;
    if let Some(ref mut value) = page {
        project_conversation_window_page(&ctx.config.data_home, value);
        peer_project_agent::SessionSupervisor::project_worker_history_times(
            &ctx.config.data_home,
            value,
        );
    }
    Ok(page.unwrap_or(Value::Null))
}

pub async fn handle_update_title(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: UpdateTitleParams = serde_json::from_value(params_val)
        .map_err(|err| RpcError::invalid_params(format!("Invalid updateTitle params: {err}")))?;
    let updated = ConversationStore::new(&ctx.config.data_home)
        .update_title(&params.id, &params.title, params.source.as_deref())
        .map_err(map_store_error)?;
    if let Some(ref meta) = updated {
        emit_conversation_changed(ctx, &params.id, workspace_path_of(meta), "metadata-updated")
            .await;
    }
    Ok(updated.unwrap_or(Value::Null))
}

pub async fn handle_update_mode(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: UpdateModeParams = serde_json::from_value(params_val)
        .map_err(|err| RpcError::invalid_params(format!("Invalid updateMode params: {err}")))?;
    let updated = ConversationStore::new(&ctx.config.data_home)
        .update_mode_classic(&params.id, &params.mode)
        .map_err(map_store_error)?;
    if let Some(ref meta) = updated {
        emit_conversation_changed(ctx, &params.id, workspace_path_of(meta), "metadata-updated")
            .await;
    }
    Ok(updated.unwrap_or(Value::Null))
}

pub async fn handle_update_fast_mode(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: UpdateFastModeParams = serde_json::from_value(params_val)
        .map_err(|err| RpcError::invalid_params(format!("Invalid updateFastMode params: {err}")))?;
    let updated = ConversationStore::new(&ctx.config.data_home)
        .update_fast_mode(&params.id, params.fast_mode)
        .map_err(map_store_error)?;
    if let Some(ref meta) = updated {
        emit_conversation_changed(ctx, &params.id, workspace_path_of(meta), "metadata-updated")
            .await;
    }
    Ok(updated.unwrap_or(Value::Null))
}

pub async fn handle_update_preferred_execution_isolation(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: UpdateIsolationParams = serde_json::from_value(params_val).map_err(|err| {
        RpcError::invalid_params(format!(
            "Invalid updatePreferredExecutionIsolation params: {err}"
        ))
    })?;
    let updated = ConversationStore::new(&ctx.config.data_home)
        .update_preferred_execution_isolation(&params.id, &params.preferred_execution_isolation)
        .map_err(map_store_error)?;
    if let Some(ref meta) = updated {
        emit_conversation_changed(ctx, &params.id, workspace_path_of(meta), "metadata-updated")
            .await;
    }
    Ok(updated.unwrap_or(Value::Null))
}

pub async fn handle_update_model_effort(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: UpdateModelEffortParams = serde_json::from_value(params_val).map_err(|err| {
        RpcError::invalid_params(format!("Invalid updateModelEffort params: {err}"))
    })?;
    let mp_ref = params.model_provider_id.as_ref().map(|opt| opt.as_deref());
    let model_ref = params.model.as_ref().map(|opt| opt.as_deref());
    let updated = ConversationStore::new(&ctx.config.data_home)
        .update_model_effort_classic(&params.id, params.effort.as_deref(), mp_ref, model_ref)
        .map_err(map_store_error)?;
    if let Some(ref meta) = updated {
        emit_conversation_changed(ctx, &params.id, workspace_path_of(meta), "metadata-updated")
            .await;
    }
    Ok(updated.unwrap_or(Value::Null))
}

pub async fn handle_append_message(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: AppendMessageParams = serde_json::from_value(params_val)
        .map_err(|err| RpcError::invalid_params(format!("Invalid appendMessage params: {err}")))?;
    let meta = ConversationStore::new(&ctx.config.data_home)
        .append_classic_message(&params.id, &params.message)
        .map_err(map_store_error)?;
    if let Some(ref updated) = meta {
        emit_conversation_changed(
            ctx,
            &params.id,
            workspace_path_of(updated),
            "messages-updated",
        )
        .await;
    }
    Ok(meta.unwrap_or(Value::Null))
}

pub async fn handle_update_last_message(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: UpdateLastMessageParams = serde_json::from_value(params_val).map_err(|err| {
        RpcError::invalid_params(format!("Invalid updateLastMessage params: {err}"))
    })?;
    let updated = ConversationStore::new(&ctx.config.data_home)
        .update_last_message(&params.id, &params.content)
        .map_err(map_store_error)?;
    if let Some(ref meta) = updated {
        emit_conversation_changed(ctx, &params.id, workspace_path_of(meta), "messages-updated")
            .await;
    }
    Ok(updated.unwrap_or(Value::Null))
}

pub async fn handle_replace_messages(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: ReplaceMessagesParams = serde_json::from_value(params_val).map_err(|err| {
        RpcError::invalid_params(format!("Invalid replaceMessages params: {err}"))
    })?;
    let updated = ConversationStore::new(&ctx.config.data_home)
        .replace_messages(&params.id, &params.messages, params.allow_empty)
        .map_err(map_store_error)?;
    if let Some(ref meta) = updated {
        emit_conversation_changed(ctx, &params.id, workspace_path_of(meta), "messages-updated")
            .await;
    }
    Ok(updated.unwrap_or(Value::Null))
}

pub async fn handle_archive(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: IdParams = serde_json::from_value(params_val)
        .map_err(|err| RpcError::invalid_params(format!("Invalid archive params: {err}")))?;
    let updated = ConversationStore::new(&ctx.config.data_home)
        .set_archive_status(&params.id, true)
        .map_err(map_store_error)?;
    if let Some(ref meta) = updated {
        emit_conversation_changed(ctx, &params.id, workspace_path_of(meta), "metadata-updated")
            .await;
    }
    Ok(updated.unwrap_or(Value::Null))
}

pub async fn handle_restore(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: IdParams = serde_json::from_value(params_val)
        .map_err(|err| RpcError::invalid_params(format!("Invalid restore params: {err}")))?;
    let updated = ConversationStore::new(&ctx.config.data_home)
        .set_archive_status(&params.id, false)
        .map_err(map_store_error)?;
    if let Some(ref meta) = updated {
        emit_conversation_changed(ctx, &params.id, workspace_path_of(meta), "metadata-updated")
            .await;
    }
    Ok(updated.unwrap_or(Value::Null))
}

pub async fn handle_pin(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: IdParams = serde_json::from_value(params_val)
        .map_err(|err| RpcError::invalid_params(format!("Invalid pin params: {err}")))?;
    let updated = ConversationStore::new(&ctx.config.data_home)
        .pin_conversation(&params.id)
        .map_err(map_store_error)?;
    if let Some(ref meta) = updated {
        emit_conversation_changed(ctx, &params.id, workspace_path_of(meta), "metadata-updated")
            .await;
    }
    Ok(updated.unwrap_or(Value::Null))
}

pub async fn handle_unpin(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: IdParams = serde_json::from_value(params_val)
        .map_err(|err| RpcError::invalid_params(format!("Invalid unpin params: {err}")))?;
    let updated = ConversationStore::new(&ctx.config.data_home)
        .unpin_conversation(&params.id)
        .map_err(map_store_error)?;
    if let Some(ref meta) = updated {
        emit_conversation_changed(ctx, &params.id, workspace_path_of(meta), "metadata-updated")
            .await;
    }
    Ok(updated.unwrap_or(Value::Null))
}

pub async fn handle_reorder_pinned(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: ReorderPinnedParams = serde_json::from_value(params_val)
        .map_err(|err| RpcError::invalid_params(format!("Invalid reorderPinned params: {err}")))?;
    let result = ConversationStore::new(&ctx.config.data_home)
        .reorder_pinned(&params.ids)
        .map_err(map_store_error)?;
    let first_id = params.ids.first().map(String::as_str).unwrap_or("");
    emit_conversation_changed(ctx, first_id, None, "metadata-updated").await;
    Ok(result)
}

pub async fn handle_auto_archive(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: AutoArchiveParams = if params_val.is_null() {
        AutoArchiveParams::default()
    } else {
        serde_json::from_value(params_val)
            .map_err(|err| RpcError::invalid_params(format!("Invalid autoArchive params: {err}")))?
    };
    let mut excluded: HashSet<String> = params.exclude_ids.into_iter().collect();
    let active = ctx.streams.list_active();
    if let Some(ids) = active["conversationIds"].as_array() {
        for v in ids {
            if let Some(s) = v.as_str() {
                excluded.insert(s.to_owned());
            }
        }
    }
    let exclude_list: Vec<String> = excluded.into_iter().collect();
    let result = ConversationStore::new(&ctx.config.data_home)
        .auto_archive(&params.before, &exclude_list)
        .map_err(map_store_error)?;
    if let Some(archived_ids) = result["archivedIds"].as_array() {
        for archived in archived_ids {
            if let Some(id) = archived.as_str() {
                emit_conversation_changed(ctx, id, None, "metadata-updated").await;
            }
        }
    }
    Ok(result)
}

pub async fn handle_delete(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: IdParams = serde_json::from_value(params_val)
        .map_err(|err| RpcError::invalid_params(format!("Invalid delete params: {err}")))?;
    if params.id.trim().is_empty() {
        return Err(RpcError::invalid_params("id must not be empty"));
    }
    let active = ctx.streams.list_active();
    if active["conversationIds"]
        .as_array()
        .is_some_and(|arr| arr.iter().any(|v| v == params.id.as_str()))
    {
        return Err(RpcError::invalid_params("conversation_execution_busy"));
    }

    let store = ConversationStore::new(&ctx.config.data_home);
    let prior_workspace = store
        .read_metadata(&params.id)
        .ok()
        .and_then(|snap| snap.metadata)
        .and_then(|m| {
            m.get("workspacePath")
                .and_then(Value::as_str)
                .map(str::to_owned)
        });

    match delete_session(&ctx.config.data_home, &params.id) {
        Ok(()) | Err(StoreError::NotFound) => {}
        Err(err) => return Err(map_store_error(err)),
    }
    let _ = ToolArtifactStore::new(&ctx.config.data_home).remove_conversation(&params.id);

    let remaining = store
        .list_all_metas_with_counts()
        .map_err(map_store_error)?;
    emit_conversation_changed(ctx, &params.id, prior_workspace.as_deref(), "deleted").await;
    Ok(Value::Array(remaining))
}

pub async fn handle_add_usage(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: AddUsageParams = serde_json::from_value(params_val)
        .map_err(|err| RpcError::invalid_params(format!("Invalid addUsage params: {err}")))?;
    let store = ConversationStore::new(&ctx.config.data_home);
    let updated = store
        .add_usage_classic(&params.id, &params.usage)
        .map_err(map_store_error)?;
    if updated.is_some() {
        let ws = store
            .read_metadata(&params.id)
            .ok()
            .and_then(|snap| snap.metadata)
            .and_then(|m| {
                m.get("workspacePath")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            });
        emit_conversation_changed(ctx, &params.id, ws.as_deref(), "metadata-updated").await;
    }
    Ok(updated.unwrap_or(Value::Null))
}

pub async fn handle_mark_read(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: IdParams = serde_json::from_value(params_val)
        .map_err(|err| RpcError::invalid_params(format!("Invalid markRead params: {err}")))?;
    let updated = ConversationStore::new(&ctx.config.data_home)
        .mark_read(&params.id)
        .map_err(map_store_error)?;
    Ok(updated.unwrap_or(Value::Null))
}

/// Computes the isolated browser session partition for a conversation without
/// requiring the outer desktop shell to read `conversations/` or `projects/`.
pub fn handle_browser_partition(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: BrowserPartitionParams = if params_val.is_null() {
        return Ok(
            json!({ "partition": Value::Null, "owner": Value::Null, "workspaceId": Value::Null }),
        );
    } else {
        serde_json::from_value(params_val).map_err(|err| {
            RpcError::invalid_params(format!("Invalid browser_partition params: {err}"))
        })?
    };
    let cid = params.conversation_id.as_str();
    if cid.is_empty() || cid.len() > 200 {
        return Ok(
            json!({ "partition": Value::Null, "owner": Value::Null, "workspaceId": Value::Null }),
        );
    }
    let store = ConversationStore::new(&ctx.config.data_home);
    let meta = match store.read_metadata(cid) {
        Ok(snap) => match snap.metadata {
            Some(m) => m,
            None => {
                return Ok(json!({
                    "partition": Value::Null,
                    "owner": Value::Null,
                    "workspaceId": Value::Null,
                }));
            }
        },
        Err(_) => {
            return Ok(json!({
                "partition": Value::Null,
                "owner": Value::Null,
                "workspaceId": Value::Null,
            }));
        }
    };
    if meta
        .get("archivedAt")
        .is_some_and(|v| !v.is_null() && v.as_str().is_some_and(|s| !s.is_empty()))
    {
        return Ok(
            json!({ "partition": Value::Null, "owner": Value::Null, "workspaceId": Value::Null }),
        );
    }

    let profiles = BotProfileStore::new(&ctx.config.data_home);
    let mut bot_workspace_id: Option<String> = None;
    for ws_id in profiles.list_workspace_ids() {
        if let Some(profile) = profiles.read(&ws_id)
            && profile.is_active()
            && profile.agent_conversation_id.as_deref() == Some(cid)
        {
            bot_workspace_id = Some(ws_id);
            break;
        }
    }

    let owner = if let Some(ref ws_id) = bot_workspace_id {
        ws_id.clone()
    } else {
        let Some(ws_path) = meta.get("workspacePath").and_then(Value::as_str) else {
            return Ok(json!({
                "partition": Value::Null,
                "owner": Value::Null,
                "workspaceId": Value::Null,
            }));
        };
        let path = Path::new(ws_path);
        if !path.is_absolute() {
            return Ok(json!({
                "partition": Value::Null,
                "owner": Value::Null,
                "workspaceId": Value::Null,
            }));
        }
        let Ok(real_ws) = std::fs::canonicalize(path) else {
            return Ok(json!({
                "partition": Value::Null,
                "owner": Value::Null,
                "workspaceId": Value::Null,
            }));
        };
        let real_ws_str = real_ws.to_string_lossy();
        let owner_key = serde_json::to_string(&[real_ws_str.as_ref(), cid])
            .map_err(|err| RpcError::internal_error(err.to_string()))?;
        format!("@classic-{}", sha256_hex(&owner_key))
    };

    let partition_key = serde_json::to_string(&[owner.as_str(), cid])
        .map_err(|err| RpcError::internal_error(err.to_string()))?;
    let partition = format!("peer-browser-{}", sha256_hex(&partition_key));
    Ok(json!({
        "partition": partition,
        "owner": owner,
        "workspaceId": bot_workspace_id,
    }))
}

fn parse_runtime_mode(mode: &str) -> RuntimeMode {
    match mode {
        "plan" => RuntimeMode::Plan,
        "goal" => RuntimeMode::Goal,
        _ => RuntimeMode::Chat,
    }
}

/// Restores or recounts a conversation's `ContextAccountingSnapshot` in Rust Core
/// using `peer_runtime::context_accounting::ContextCapacity` and exact provider token
/// counting (`peer_runtime::model::count`), replacing Electron main's 190-line JS path.
pub async fn handle_context_restored(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: ContextRestoredParams = if params_val.is_null() {
        ContextRestoredParams::default()
    } else {
        serde_json::from_value(params_val).map_err(|err| {
            RpcError::invalid_params(format!("Invalid context_restored params: {err}"))
        })?
    };
    let cid = params.conversation_id.trim();
    if cid.is_empty() {
        return Ok(Value::Null);
    }

    let store = ConversationStore::new(&ctx.config.data_home);
    let history = match store.read_execution_history(cid) {
        Ok(h) => h,
        Err(StoreError::NotFound | StoreError::InvalidInput) => return Ok(Value::Null),
        Err(err) => return Err(map_store_error(err)),
    };
    if history.history.messages.is_empty() {
        return Ok(Value::Null);
    }
    let projected = match project_history(&history.history.messages) {
        Ok(p) => p,
        Err(_) => return Ok(Value::Null),
    };
    let active_messages = projected["messages"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if active_messages.is_empty() {
        return Ok(Value::Null);
    }

    let meta = store
        .read_metadata(cid)
        .ok()
        .and_then(|snap| snap.metadata)
        .unwrap_or_else(|| json!({}));
    let requested_provider = params
        .model_provider_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            meta.get("modelProviderId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .map(str::to_owned);
    let effort = meta
        .get("effort")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("default")
        .to_owned();
    let mode_str = meta
        .get("mode")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("chat");
    let workspace_path = meta
        .get("workspacePath")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("")
        .to_owned();

    let cancel = ctx.peer.shutdown_child_token();
    let loader = ctx.config.model_loader.clone();
    let data_home = ctx.config.data_home.clone();
    let resolved = match loader {
        Some(custom) => custom(
            data_home.clone(),
            requested_provider.clone(),
            Some(effort.clone()),
            false,
            cancel.clone(),
        )
        .await
        .ok(),
        None => classic::resolve_default_model(
            data_home.clone(),
            requested_provider.clone(),
            Some(effort.clone()),
            false,
            cancel.clone(),
        )
        .await
        .ok(),
    };

    let (model_key, context_window, supports_count) = match resolved.as_ref() {
        Some(r) => (
            format!("{}::{}", r.provider_id, r.model.model_id()),
            r.model.context_window(),
            r.model.supports_input_count(),
        ),
        None => ("default::default".to_owned(), None, false),
    };

    let binding = peer_protocol::context_history_binding(&history.history.messages)
        .unwrap_or_else(|_| json!({}));
    let binding_epoch = if binding["selectionVersion"] == 1 {
        binding["compactionEpoch"].as_u64()
    } else {
        None
    };

    let saved = store
        .read_context_snapshot(&history, &model_key)
        .ok()
        .flatten();
    let mut capacity = ContextCapacity::new(cid, &model_key, context_window, 0, supports_count);
    let _ = capacity.restore(
        saved.as_ref(),
        binding_epoch,
        history.history.content_revision,
    );

    let now_ms = now_epoch_ms();
    if let Some(ref resolved_model) = resolved
        && resolved_model.model.supports_input_count()
    {
        let mode = parse_runtime_mode(mode_str);
        let servers = McpRegistryStore::new(&data_home)
            .list_installed()
            .ok()
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        let registry_path = data_home.join("mcp-registry.json");
        let registry_path_str = registry_path.to_string_lossy();
        let instructions = if !workspace_path.is_empty() {
            ProjectInstructions::observe_host(Path::new(&workspace_path), &data_home, &cancel)
                .unwrap_or_default()
        } else {
            ProjectInstructions::default()
        };
        let continuity: Vec<Value> = projected["continuitySummary"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(|summary| {
                vec![json!({
                    "id": "conversation.compaction.summary",
                    "title": "Conversation Continuity",
                    "content": summary,
                    "source": "compaction_summary",
                    "priority": 0,
                })]
            })
            .unwrap_or_default();
        let system_prompt = assemble_conversation_context(
            &ConversationContext {
                conversation: cid,
                workspace: &workspace_path,
                provider: resolved_model.model.provider(),
                model: resolved_model.model.model_id(),
                mode,
                effort: &effort,
                registry_path: &registry_path_str,
                servers: &servers,
                skill_names: &[],
                instructions: &instructions,
                working_plan: None,
                goal_runner: None,
                runtime_reminders: &[],
                context_attachments: &[],
                context_extensions: &[],
            },
            &continuity,
            &Utc::now().to_rfc3339(),
        )
        .ok()
        .and_then(|assembled| assembled["rendered"].as_str().map(str::to_owned))
        .unwrap_or_default();

        let tools = ProviderRegistry::for_project_agent()
            .project_for_mode(mode, None)
            .map(|proj| proj.definitions())
            .unwrap_or_else(|_| json!([]));

        let history_payload = json!({ "messages": active_messages });
        let live = LiveHistory::default();
        if let Ok(prepared) =
            resolved_model
                .model
                .prepare_request(&system_prompt, &history_payload, &tools, &live)
        {
            let fingerprint = prepared.fingerprint().to_owned();
            let count_result = prepared.count_input_tokens(&cancel).await.map_err(|_| ());
            let _ = capacity.built(
                &fingerprint,
                history.history.content_revision,
                count_result,
                now_ms,
            );
        }
    }

    let snapshot = capacity.snapshot(now_ms);
    let existing = meta.get("contextSnapshot");
    let would_clobber_observed = snapshot["pressureSource"] == "unknown"
        && existing.is_some_and(|ex| {
            ex["version"].as_u64() == Some(1)
                && ex["pressureSource"] == "provider_usage"
                && ex["modelKey"] == snapshot["modelKey"]
        });
    if !would_clobber_observed {
        let _ = store.write_context_snapshot(&history, &snapshot);
    }
    Ok(snapshot)
}

pub async fn handle_set_active(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let conv_id = params_val["conversationId"]
        .as_str()
        .or_else(|| params_val["id"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    ctx.notifications()
        .set_foreground(None, Some(conv_id.clone()), None);
    if let Some(ref id) = conv_id {
        let store = ConversationStore::new(&ctx.config.data_home);
        let _ = store.mark_read(id);
        let _ = ctx.notifications().mark_read(id, None);
        let _ = ctx
            .task_overview()
            .mark_read_batch(std::slice::from_ref(id), &Utc::now().to_rfc3339());
    }
    Ok(json!({
        "ok": true,
        "conversationId": conv_id,
    }))
}

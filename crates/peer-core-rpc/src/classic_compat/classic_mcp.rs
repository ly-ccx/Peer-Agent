//! Classic MCP Registry, Vault-only credentials, inspection client, and
//! shell-agnostic OAuth2 RPC handlers (`classic.mcp.*`).

use crate::{protocol::RpcError, server::ServerContext};
use peer_runtime::mcp_manage;
use peer_store::{McpCredentialStore, McpRegistryStore, StoreError};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use zeroize::Zeroizing;

fn map_store_error(err: StoreError) -> RpcError {
    match err {
        StoreError::InvalidInput | StoreError::McpCredentialInvalid => {
            RpcError::invalid_params(err.code())
        }
        StoreError::NotFound => RpcError::invalid_params("mcp_server_not_found"),
        _ => RpcError::internal_error(err.code()),
    }
}

fn map_manage_error(err: String) -> RpcError {
    if matches!(
        err.as_str(),
        "mcp_server_not_found"
            | "mcp_credential_invalid"
            | "mcp_credential_kind_invalid"
            | "mcp_url_invalid"
            | "MCP credential secret is required."
            | "MCP HTTP header credential requires headerName."
            | "MCP stdio env credential requires envName."
            | "Invalid MCP credential header name."
            | "Invalid MCP credential env name."
            | "Invalid MCP OAuth URL."
            | "MCP resource uri is required."
            | "MCP prompt name is required."
            | "serverUrl and serverName are required"
    ) {
        RpcError::invalid_params(err)
    } else {
        RpcError::internal_error(err)
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerIdParams {
    #[serde(default)]
    server_id: Option<String>,
    #[serde(default)]
    mcp_id: Option<String>,
}

impl ServerIdParams {
    fn resolve_id(&self) -> Result<&str, RpcError> {
        self.server_id
            .as_deref()
            .or(self.mcp_id.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| RpcError::invalid_params("serverId or mcpId is required"))
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetEnabledParams {
    #[serde(default)]
    server_id: Option<String>,
    #[serde(default)]
    mcp_id: Option<String>,
    #[serde(default)]
    enabled: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetToolVisibilityParams {
    #[serde(default)]
    server_id: Option<String>,
    #[serde(default)]
    mcp_id: Option<String>,
    tool_name: String,
    #[serde(default)]
    visible: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConnectAndRegisterParams {
    server_url: String,
    server_name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadResourceParams {
    #[serde(default)]
    server_id: Option<String>,
    #[serde(default)]
    mcp_id: Option<String>,
    uri: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GetPromptParams {
    #[serde(default)]
    server_id: Option<String>,
    #[serde(default)]
    mcp_id: Option<String>,
    name: String,
    #[serde(default)]
    arguments: Option<Map<String, Value>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OAuthFinishParams {
    #[serde(default)]
    server_id: Option<String>,
    #[serde(default)]
    mcp_id: Option<String>,
    #[serde(default)]
    authorization_code: Option<String>,
    #[serde(default)]
    code: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OAuthCancelParams {
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    server_id: Option<String>,
    #[serde(default)]
    mcp_id: Option<String>,
}

pub fn handle_list_installed(ctx: &ServerContext) -> Result<Value, RpcError> {
    McpRegistryStore::new(&ctx.config.data_home)
        .list_installed()
        .map_err(map_store_error)
}

pub fn handle_list_capabilities(ctx: &ServerContext) -> Result<Value, RpcError> {
    McpRegistryStore::new(&ctx.config.data_home)
        .list_capability_manifests()
        .map_err(map_store_error)
}

pub fn handle_list_credentials(ctx: &ServerContext) -> Result<Value, RpcError> {
    let items = McpCredentialStore::new(&ctx.config.data_home)
        .list_metadata()
        .map_err(map_store_error)?;
    Ok(Value::Array(items))
}

pub async fn handle_put_credential(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let cancel = ctx.shutdown_token().child_token();
    mcp_manage::put_credential(&ctx.config.data_home, &params_val, &cancel)
        .await
        .map_err(map_manage_error)
}

pub async fn handle_delete_credential(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let raw_ref = params_val
        .as_str()
        .or_else(|| params_val["credentialRef"].as_str())
        .or_else(|| params_val["id"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| RpcError::invalid_params("credentialRef is required"))?;
    let cancel = ctx.shutdown_token().child_token();
    mcp_manage::delete_credential(&ctx.config.data_home, raw_ref, &cancel)
        .await
        .map_err(map_manage_error)
}

pub fn handle_upsert_server(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    if !params_val.is_object() {
        return Err(RpcError::invalid_params(
            "MCP server config must be an object",
        ));
    }
    McpRegistryStore::new(&ctx.config.data_home)
        .upsert_server(&params_val)
        .map_err(map_store_error)
}

pub async fn handle_uninstall(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: ServerIdParams = serde_json::from_value(params_val)
        .map_err(|err| RpcError::invalid_params(format!("Invalid mcp.uninstall params: {err}")))?;
    let id = params.resolve_id()?;
    let (servers, bound_credential_ref) = McpRegistryStore::new(&ctx.config.data_home)
        .uninstall(id)
        .map_err(map_store_error)?;
    let mut credential_deleted = false;
    if let Some(ref cred_ref) = bound_credential_ref {
        let cancel = ctx.shutdown_token().child_token();
        credential_deleted =
            mcp_manage::delete_credential_for_uninstall(&ctx.config.data_home, cred_ref, &cancel)
                .await;
    }
    Ok(json!({
        "servers": servers,
        "boundCredentialRef": bound_credential_ref,
        "credentialDeleted": credential_deleted,
    }))
}

pub fn handle_set_enabled(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: SetEnabledParams = serde_json::from_value(params_val)
        .map_err(|err| RpcError::invalid_params(format!("Invalid mcp.setEnabled params: {err}")))?;
    let id = params
        .server_id
        .as_deref()
        .or(params.mcp_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| RpcError::invalid_params("serverId or mcpId is required"))?;
    McpRegistryStore::new(&ctx.config.data_home)
        .set_enabled(id, params.enabled)
        .map_err(map_store_error)
}

pub fn handle_set_tool_visibility(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: SetToolVisibilityParams = serde_json::from_value(params_val).map_err(|err| {
        RpcError::invalid_params(format!("Invalid mcp.setToolVisibility params: {err}"))
    })?;
    let id = params
        .server_id
        .as_deref()
        .or(params.mcp_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| RpcError::invalid_params("serverId or mcpId is required"))?;
    McpRegistryStore::new(&ctx.config.data_home)
        .set_tool_visibility(id, &params.tool_name, params.visible)
        .map_err(map_store_error)
}

pub async fn handle_test_connection(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let cancel = ctx.shutdown_token().child_token();
    mcp_manage::test_connection(&ctx.config.data_home, &params_val, &cancel)
        .await
        .map_err(map_manage_error)
}

pub async fn handle_refresh_manifest(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: ServerIdParams = serde_json::from_value(params_val).map_err(|err| {
        RpcError::invalid_params(format!("Invalid mcp.refreshManifest params: {err}"))
    })?;
    let id = params.resolve_id()?;
    let cancel = ctx.shutdown_token().child_token();
    mcp_manage::refresh_manifest(&ctx.config.data_home, id, &cancel)
        .await
        .map_err(map_manage_error)
}

pub async fn handle_connect_and_register(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: ConnectAndRegisterParams = serde_json::from_value(params_val).map_err(|err| {
        RpcError::invalid_params(format!("Invalid mcp.connectAndRegister params: {err}"))
    })?;
    let cancel = ctx.shutdown_token().child_token();
    mcp_manage::connect_and_register(
        &ctx.config.data_home,
        &params.server_url,
        &params.server_name,
        &cancel,
    )
    .await
    .map_err(map_manage_error)
}

pub async fn handle_read_resource(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: ReadResourceParams = serde_json::from_value(params_val).map_err(|err| {
        RpcError::invalid_params(format!("Invalid mcp.readResource params: {err}"))
    })?;
    let id = params
        .server_id
        .as_deref()
        .or(params.mcp_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| RpcError::invalid_params("serverId or mcpId is required"))?;
    let cancel = ctx.shutdown_token().child_token();
    mcp_manage::read_resource(&ctx.config.data_home, id, &params.uri, &cancel)
        .await
        .map_err(map_manage_error)
}

pub async fn handle_get_prompt(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: GetPromptParams = serde_json::from_value(params_val)
        .map_err(|err| RpcError::invalid_params(format!("Invalid mcp.getPrompt params: {err}")))?;
    let id = params
        .server_id
        .as_deref()
        .or(params.mcp_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| RpcError::invalid_params("serverId or mcpId is required"))?;
    let cancel = ctx.shutdown_token().child_token();
    mcp_manage::get_prompt(
        &ctx.config.data_home,
        id,
        &params.name,
        params.arguments,
        &cancel,
    )
    .await
    .map_err(map_manage_error)
}

pub async fn handle_oauth_start(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: ServerIdParams = serde_json::from_value(params_val)
        .map_err(|err| RpcError::invalid_params(format!("Invalid mcp.oauthStart params: {err}")))?;
    let id = params.resolve_id()?.to_owned();
    ctx.mcp()
        .start_oauth(
            ctx.config.data_home.clone(),
            ctx.hub().clone(),
            ctx.shutdown_token(),
            id,
        )
        .await
}

pub async fn handle_oauth_finish(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: OAuthFinishParams = serde_json::from_value(params_val).map_err(|err| {
        RpcError::invalid_params(format!("Invalid mcp.oauthFinish params: {err}"))
    })?;
    let id = params
        .server_id
        .as_deref()
        .or(params.mcp_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| RpcError::invalid_params("serverId or mcpId is required"))?
        .to_owned();
    let code = Zeroizing::new(
        params
            .authorization_code
            .or(params.code)
            .unwrap_or_default(),
    );
    ctx.mcp()
        .finish_oauth(
            ctx.config.data_home.clone(),
            ctx.hub().clone(),
            ctx.shutdown_token(),
            id,
            code,
        )
        .await
}

pub async fn handle_oauth_cancel(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: OAuthCancelParams = if params_val.is_null() {
        OAuthCancelParams {
            session_id: None,
            server_id: None,
            mcp_id: None,
        }
    } else {
        serde_json::from_value(params_val).map_err(|err| {
            RpcError::invalid_params(format!("Invalid mcp.oauthCancel params: {err}"))
        })?
    };
    let server_id = params.server_id.as_deref().or(params.mcp_id.as_deref());
    Ok(ctx
        .mcp()
        .cancel_oauth(params.session_id.as_deref(), server_id)
        .await)
}

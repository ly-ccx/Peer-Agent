//! Host-independent MCP management operations: Vault v2 credential CRUD,
//! bounded inspection client (test_connection, refresh_manifest,
//! connect_and_register, read_resource, get_prompt), and secret redaction.

use crate::{
    CancellationToken,
    credentials::{CredentialError, HelperClient},
    mcp::Connection,
    mcp_auth::{self, SensitiveConfig},
    mcp_oauth,
    model_config::connectivity::sanitize_diagnostic_detail,
};
use peer_store::{McpCredentialStore, McpRegistryStore, normalize_mcp_credential_ref};
use reqwest::Url;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;
use zeroize::Zeroizing;

const MAX_ENVELOPE_BYTES: usize = 256 * 1024;
const CREDENTIAL_PREFIX: &str = "mcp-cred:";

fn now_iso() -> String {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_owned())
}

fn is_valid_http_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                        | b'-'
                )
        })
}

fn is_valid_env_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn normalize_oauth_url(value: Option<&Value>) -> Result<String, String> {
    let Some(raw) = value.and_then(Value::as_str).map(str::trim) else {
        return Ok(String::new());
    };
    if raw.is_empty() {
        return Ok(String::new());
    }
    let parsed = Url::parse(raw).map_err(|_| "Invalid MCP OAuth URL.".to_owned())?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err("Invalid MCP OAuth URL.".to_owned());
    }
    Ok(parsed.to_string())
}

fn normalize_scopes(value: Option<&Value>) -> Vec<String> {
    let Some(val) = value else {
        return Vec::new();
    };
    if let Some(arr) = val.as_array() {
        return arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
    }
    if let Some(text) = val.as_str() {
        return text
            .split(|c: char| c.is_whitespace() || c == ',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
    }
    Vec::new()
}

fn build_oauth_view(oauth: &Value) -> Value {
    let mut out = Map::new();
    if let Some(url) = oauth["authorizationServerUrl"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.insert("authorizationServerUrl".into(), json!(url));
    }
    if let Some(cid) = oauth["clientId"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.insert("clientId".into(), json!(cid));
    }
    let has_client_secret = oauth["clientSecret"]
        .as_str()
        .is_some_and(|s| !s.is_empty())
        || oauth["clientInformation"]["client_secret"]
            .as_str()
            .is_some_and(|s| !s.is_empty());
    out.insert("clientSecretConfigured".into(), json!(has_client_secret));
    out.insert(
        "scopes".into(),
        json!(normalize_scopes(oauth.get("scopes"))),
    );
    if let Some(rurl) = oauth["redirectUrl"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.insert("redirectUrl".into(), json!(rurl));
    }
    let has_access = oauth["tokens"]["access_token"]
        .as_str()
        .is_some_and(|s| !s.is_empty());
    out.insert(
        "tokenStatus".into(),
        json!(if has_access { "available" } else { "missing" }),
    );
    let expires_ms = oauth["tokens"]["expires_at"]
        .as_f64()
        .or_else(|| oauth["tokens"]["expiresAt"].as_f64())
        .filter(|v| *v > 0.0 && v.is_finite());
    if let Some(ms) = expires_ms
        && let Ok(dt) = OffsetDateTime::from_unix_timestamp((ms / 1000.0) as i64)
        && let Ok(formatted) = dt.format(&Rfc3339)
    {
        out.insert("expiresAt".into(), json!(formatted));
    }
    Value::Object(out)
}

fn target_for_kind(kind: &str) -> &'static str {
    match kind {
        "stdio_env" => "env",
        "oauth2" => "oauth",
        _ => "header",
    }
}

fn last_four(secret: &str) -> String {
    let chars: Vec<char> = secret.chars().collect();
    let start = chars.len().saturating_sub(4);
    chars[start..].iter().collect()
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Put (create or update) an MCP credential using ADR 132 Vault v2 immutable
/// slots + fail-closed `HelperClient`. Never writes plaintext secrets to
/// `mcp-credentials.json`, logs, or errors.
pub async fn put_credential(
    home: &Path,
    input: &Value,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    if !input.is_object() {
        return Err("mcp_credential_invalid".to_owned());
    }
    let store = McpCredentialStore::new(home);
    let write_lock = store.open_write().map_err(|e| e.code().to_owned())?;

    let raw_id = input["credentialRef"]
        .as_str()
        .or_else(|| input["id"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let credential_ref = normalize_mcp_credential_ref(&raw_id);
    let id = credential_ref
        .strip_prefix(CREDENTIAL_PREFIX)
        .unwrap_or("")
        .to_owned();
    if id.is_empty() || credential_ref.len() > 1024 {
        return Err("mcp_credential_invalid".to_owned());
    }

    let old = write_lock.find_entry(&credential_ref).cloned();
    let kind = input["kind"]
        .as_str()
        .or_else(|| old.as_ref().and_then(|o| o["kind"].as_str()))
        .ok_or_else(|| "mcp_credential_kind_invalid".to_owned())?;
    if !matches!(kind, "http_bearer" | "http_header" | "stdio_env" | "oauth2") {
        return Err("mcp_credential_kind_invalid".to_owned());
    }
    if let Some(ref existing) = old
        && existing["kind"].as_str() != Some(kind)
    {
        return Err("mcp_credential_kind_invalid".to_owned());
    }

    let helper =
        HelperClient::for_home(home).map_err(|_| "credential_helper_unavailable".to_owned())?;

    let previous_payload = if let Some(ref existing) = old {
        let existing_key = existing["vaultKey"]
            .as_str()
            .ok_or_else(|| "mcp_credential_invalid".to_owned())?;
        let raw = helper
            .get(existing_key, cancel)
            .await
            .map_err(|e| {
                if e == CredentialError::Cancelled {
                    "CANCELLED".to_owned()
                } else {
                    "mcp_credential_unavailable".to_owned()
                }
            })?
            .ok_or_else(|| "mcp_credential_missing".to_owned())?;
        let parsed = SensitiveConfig(
            peer_protocol::decode_json_bounded(
                raw.expose().as_bytes(),
                peer_protocol::JsonLimits {
                    bytes: MAX_ENVELOPE_BYTES,
                    nodes: 8192,
                    depth: 32,
                    string_bytes: MAX_ENVELOPE_BYTES,
                },
            )
            .map_err(|_| "mcp_credential_invalid".to_owned())?
            .value,
        );
        if parsed.0["version"] != 1
            || parsed.0["credentialRef"] != credential_ref
            || parsed.0["kind"] != kind
        {
            return Err("mcp_credential_invalid".to_owned());
        }
        if parsed.0.get("refreshState").is_some() {
            return Err("mcp_oauth_recovery_required".to_owned());
        }
        parsed
    } else {
        SensitiveConfig(json!({}))
    };

    let mut next_payload_obj = previous_payload.0.as_object().cloned().unwrap_or_default();
    next_payload_obj.insert("version".into(), json!(1));
    next_payload_obj.insert("credentialRef".into(), json!(credential_ref));
    next_payload_obj.insert("kind".into(), json!(kind));

    let secret_last_four;
    let oauth_meta_view;

    if kind == "oauth2" {
        let mut merged_oauth = previous_payload.0["oauth"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        if let Some(patch) = input.get("oauth").and_then(Value::as_object) {
            for (k, v) in patch {
                if !v.is_null() {
                    merged_oauth.insert(k.clone(), v.clone());
                }
            }
        }
        let auth_server_url = normalize_oauth_url(merged_oauth.get("authorizationServerUrl"))?;
        let redirect_url = normalize_oauth_url(merged_oauth.get("redirectUrl"))?;
        let scopes = normalize_scopes(merged_oauth.get("scopes"));
        let client_id = merged_oauth
            .get("clientId")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        let client_secret = merged_oauth
            .get("clientSecret")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let code_verifier = merged_oauth
            .get("codeVerifier")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        merged_oauth.insert("authorizationServerUrl".into(), json!(auth_server_url));
        merged_oauth.insert("redirectUrl".into(), json!(redirect_url));
        merged_oauth.insert("scopes".into(), json!(scopes));
        merged_oauth.insert("clientId".into(), json!(client_id));
        merged_oauth.insert("clientSecret".into(), json!(client_secret));
        merged_oauth.insert("codeVerifier".into(), json!(code_verifier));

        let oauth_val = Value::Object(merged_oauth);
        oauth_meta_view = Some(build_oauth_view(&oauth_val));
        next_payload_obj.insert("oauth".into(), oauth_val);
        next_payload_obj.remove("secret");
        secret_last_four = String::new();
    } else {
        let secret = input["secret"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| {
                previous_payload.0["secret"]
                    .as_str()
                    .filter(|s| !s.is_empty())
            })
            .ok_or_else(|| "MCP credential secret is required.".to_owned())?
            .to_owned();
        secret_last_four = last_four(&secret);
        next_payload_obj.insert("secret".into(), json!(secret));
        next_payload_obj.remove("oauth");
        oauth_meta_view = None;
    }

    let sensitive_payload = SensitiveConfig(Value::Object(next_payload_obj));
    let raw = Zeroizing::new(
        serde_json::to_string(&sensitive_payload.0)
            .map_err(|_| "mcp_credential_invalid".to_owned())?,
    );
    if raw.len() > MAX_ENVELOPE_BYTES {
        return Err("mcp_credential_limit".to_owned());
    }
    drop(SensitiveConfig(
        peer_protocol::decode_json_bounded(
            raw.as_bytes(),
            peer_protocol::JsonLimits {
                bytes: MAX_ENVELOPE_BYTES,
                nodes: 8192,
                depth: 32,
                string_bytes: MAX_ENVELOPE_BYTES,
            },
        )
        .map_err(|_| "mcp_credential_limit".to_owned())?
        .value,
    ));

    let header_name = if kind == "http_header" {
        let name = input["headerName"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                old.as_ref()
                    .and_then(|o| o["headerName"].as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .ok_or_else(|| "MCP HTTP header credential requires headerName.".to_owned())?;
        if !is_valid_http_header_name(name) {
            return Err("Invalid MCP credential header name.".to_owned());
        }
        Some(name.to_owned())
    } else {
        None
    };

    let env_name = if kind == "stdio_env" {
        let name = input["envName"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                old.as_ref()
                    .and_then(|o| o["envName"].as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .ok_or_else(|| "MCP stdio env credential requires envName.".to_owned())?;
        if !is_valid_env_name(name) {
            return Err("Invalid MCP credential env name.".to_owned());
        }
        Some(name.to_owned())
    } else {
        None
    };

    let vault_key = format!(
        "mcp/{:x}/{}",
        Sha256::digest(credential_ref.as_bytes()),
        Uuid::new_v4()
    );
    helper.set(&vault_key, &raw, cancel).await.map_err(|e| {
        if e == CredentialError::Cancelled {
            "CANCELLED".to_owned()
        } else {
            "mcp_credential_unavailable".to_owned()
        }
    })?;
    let readback = helper
        .get(&vault_key, cancel)
        .await
        .map_err(|e| {
            if e == CredentialError::Cancelled {
                "CANCELLED".to_owned()
            } else {
                "mcp_credential_unavailable".to_owned()
            }
        })?
        .ok_or_else(|| "mcp_credential_verification_failed".to_owned())?;
    if !constant_time_eq(readback.expose().as_bytes(), raw.as_bytes()) {
        return Err("mcp_credential_verification_failed".to_owned());
    }

    let now = now_iso();
    let label = input["label"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            old.as_ref()
                .and_then(|o| o["label"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("MCP credential")
        .to_owned();
    let created_at = old
        .as_ref()
        .and_then(|o| o["createdAt"].as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(&now)
        .to_owned();

    let mut entry = old
        .as_ref()
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    entry.remove("secret");
    entry.insert("id".into(), json!(id));
    entry.insert("credentialRef".into(), json!(credential_ref));
    entry.insert("kind".into(), json!(kind));
    entry.insert("target".into(), json!(target_for_kind(kind)));
    entry.insert("label".into(), json!(label));
    entry.insert("createdAt".into(), json!(created_at));
    entry.insert("updatedAt".into(), json!(now));
    entry.insert("lastFour".into(), json!(secret_last_four));
    entry.insert("vaultKey".into(), json!(vault_key));
    entry.insert("storage".into(), json!("vault"));
    if let Some(hn) = header_name {
        entry.insert("headerName".into(), json!(hn));
    } else {
        entry.remove("headerName");
    }
    if let Some(en) = env_name {
        entry.insert("envName".into(), json!(en));
    } else {
        entry.remove("envName");
    }
    if let Some(ov) = oauth_meta_view {
        entry.insert("oauth".into(), ov);
    } else {
        entry.remove("oauth");
    }

    write_lock
        .commit_upsert(Value::Object(entry))
        .map_err(|e| e.code().to_owned())
}

/// Atomically remove an MCP credential from both `mcp-credentials.json` and the
/// encrypted Vault (`HelperClient::delete`).
pub async fn delete_credential(
    home: &Path,
    raw_ref: &str,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let credential_ref = normalize_mcp_credential_ref(raw_ref);
    if credential_ref.is_empty() {
        return Err("mcp_credential_invalid".to_owned());
    }
    let store = McpCredentialStore::new(home);
    let mut write_lock = store.open_write().map_err(|e| e.code().to_owned())?;
    let removed_key = write_lock
        .remove_entry(&credential_ref)
        .map_err(|e| e.code().to_owned())?;
    if let Some(vault_key) = removed_key {
        let helper =
            HelperClient::for_home(home).map_err(|_| "credential_helper_unavailable".to_owned())?;
        helper.delete(&vault_key, cancel).await.map_err(|e| {
            if e == CredentialError::Cancelled {
                "CANCELLED".to_owned()
            } else {
                "mcp_credential_unavailable".to_owned()
            }
        })?;
        write_lock.release().map_err(|e| e.code().to_owned())?;
        Ok(json!({ "credentialRef": credential_ref, "deleted": true }))
    } else {
        write_lock.release().map_err(|e| e.code().to_owned())?;
        Ok(json!({ "credentialRef": credential_ref, "deleted": false }))
    }
}

/// Clean up a server's bound credential during `uninstall`, provided no other
/// remaining installed server still references it. Always removes metadata
/// atomically and deletes the Vault slot when the helper is available.
pub async fn delete_credential_for_uninstall(
    home: &Path,
    raw_ref: &str,
    cancel: &CancellationToken,
) -> bool {
    let credential_ref = normalize_mcp_credential_ref(raw_ref);
    if credential_ref.is_empty() {
        return false;
    }
    if McpRegistryStore::new(home)
        .has_credential_reference(&credential_ref)
        .unwrap_or(false)
    {
        return false;
    }
    let store = McpCredentialStore::new(home);
    let Ok(mut write_lock) = store.open_write() else {
        return false;
    };
    let removed_key = match write_lock.remove_entry(&credential_ref) {
        Ok(key) => key,
        Err(_) => return false,
    };
    let deleted = removed_key.is_some();
    if let Some(vault_key) = removed_key
        && let Ok(helper) = HelperClient::for_home(home)
    {
        let _ = helper.delete(&vault_key, cancel).await;
    }
    let _ = write_lock.release();
    deleted
}

fn sanitize_error_text(raw: &str, config: &Value) -> String {
    let redacted = crate::mcp::result_redact(json!(raw), config);
    let text = redacted.as_str().unwrap_or(raw);
    let cleaned = sanitize_diagnostic_detail(text);
    if cleaned.trim().is_empty() {
        "mcp_connection_failed".to_owned()
    } else {
        cleaned
    }
}

fn is_auth_required_code(code: &str) -> bool {
    let lower = code.to_ascii_lowercase();
    matches!(
        code,
        "mcp_http_unauthorized"
            | "mcp_oauth_authorization_required"
            | "mcp_oauth_recovery_required"
            | "mcp_oauth_refresh_required"
            | "mcp_credential_missing"
    ) || lower.contains("401")
        || lower.contains("403")
        || lower.contains("unauthorized")
        || lower.contains("forbidden")
        || lower.contains("authorization required")
        || lower.contains("authentication required")
        || lower.contains("invalid_token")
        || lower.contains("www-authenticate")
}

fn normalize_server_for_inspect(server: &Value) -> Result<Value, String> {
    if !server.is_object() {
        return Err("MCP server config must be an object".to_owned());
    }
    let transport = match server["transport"].as_str() {
        Some("stdio") => "stdio",
        Some("sse") => "sse",
        _ => "streamable_http",
    };
    let mut normalized = server.clone();
    normalized["transport"] = json!(transport);
    if transport == "stdio" {
        let cmd = normalized["command"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| "MCP stdio server requires command.".to_owned())?;
        normalized["command"] = json!(cmd);
    } else {
        let raw_url = normalized["url"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                normalized["serverUrl"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
            })
            .map(str::trim)
            .map(str::to_owned)
            .ok_or_else(|| "MCP HTTP server requires url.".to_owned())?;
        let parsed = Url::parse(&raw_url).map_err(|_| "mcp_url_invalid".to_owned())?;
        if !matches!(parsed.scheme(), "http" | "https")
            || parsed.host_str().is_none()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
        {
            return Err("mcp_url_invalid".to_owned());
        }
        normalized["url"] = json!(raw_url);
        normalized["serverUrl"] = json!(raw_url);
    }
    Ok(normalized)
}

async fn resolve_server_config(
    home: &Path,
    server: &Value,
    cancel: &CancellationToken,
) -> Result<SensitiveConfig, &'static str> {
    let binding = mcp_auth::binding(home, server)?;
    match mcp_auth::resolve(home, server.clone(), binding.as_ref(), cancel).await {
        Ok(resolved) => Ok(resolved),
        Err("mcp_oauth_refresh_required") => {
            if let Some(server_id) = server["id"]
                .as_str()
                .or_else(|| server["mcpId"].as_str())
                .filter(|s| !s.is_empty())
            {
                mcp_oauth::refresh(home, server_id, cancel).await?;
                let refreshed_binding = mcp_auth::binding(home, server)?;
                mcp_auth::resolve(home, server.clone(), refreshed_binding.as_ref(), cancel).await
            } else {
                Err("mcp_oauth_refresh_required")
            }
        }
        Err(err) => Err(err),
    }
}

fn normalize_tool_summary(tool: &Value) -> Option<Value> {
    let name = tool["name"].as_str()?.trim();
    if name.is_empty() {
        return None;
    }
    let description = tool["description"].as_str().unwrap_or("");
    let input_schema = if tool["inputSchema"].is_object() {
        tool["inputSchema"].clone()
    } else {
        json!({ "type": "object", "additionalProperties": true })
    };
    Some(json!({
        "name": name,
        "description": description,
        "inputSchema": input_schema,
    }))
}

fn normalize_resource_summary(resource: &Value) -> Option<Value> {
    let uri = resource["uri"].as_str()?.trim();
    if uri.is_empty() {
        return None;
    }
    let name = resource["name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(uri);
    let description = resource["description"].as_str().unwrap_or("");
    let mime_type = resource["mimeType"].as_str().unwrap_or("");
    Some(json!({
        "uri": uri,
        "name": name,
        "description": description,
        "mimeType": mime_type,
    }))
}

fn normalize_prompt_summary(prompt: &Value) -> Option<Value> {
    let name = prompt["name"].as_str()?.trim();
    if name.is_empty() {
        return None;
    }
    let description = prompt["description"].as_str().unwrap_or("");
    let arguments = if prompt["arguments"].is_array() {
        prompt["arguments"].clone()
    } else {
        json!([])
    };
    Some(json!({
        "name": name,
        "description": description,
        "arguments": arguments,
    }))
}

async fn discover_manifest(
    home: &Path,
    server: &Value,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let normalized = normalize_server_for_inspect(server)?;
    let resolved = resolve_server_config(home, &normalized, cancel)
        .await
        .map_err(str::to_owned)?;
    let (peer, conn) = Connection::open_inspect(&resolved.0, cancel)
        .await
        .map_err(|code| sanitize_error_text(code, &resolved.0))?;

    let server_info = peer
        .server_info()
        .map(|info| peer.state.redact_value(info, &resolved.0));

    let mut errors = Vec::new();
    let tools = match peer.list_tools(cancel).await {
        Ok(items) => items
            .into_iter()
            .map(|item| peer.state.redact_value(item, &resolved.0))
            .filter_map(|item| normalize_tool_summary(&item))
            .collect::<Vec<_>>(),
        Err(err) => {
            errors.push(json!({
                "kind": "tools",
                "message": sanitize_error_text(&err, &resolved.0),
            }));
            Vec::new()
        }
    };
    let resources = match peer.list_resources(cancel).await {
        Ok(items) => items
            .into_iter()
            .map(|item| peer.state.redact_value(item, &resolved.0))
            .filter_map(|item| normalize_resource_summary(&item))
            .collect::<Vec<_>>(),
        Err(err) => {
            errors.push(json!({
                "kind": "resources",
                "message": sanitize_error_text(&err, &resolved.0),
            }));
            Vec::new()
        }
    };
    let prompts = match peer.list_prompts(cancel).await {
        Ok(items) => items
            .into_iter()
            .map(|item| peer.state.redact_value(item, &resolved.0))
            .filter_map(|item| normalize_prompt_summary(&item))
            .collect::<Vec<_>>(),
        Err(err) => {
            errors.push(json!({
                "kind": "prompts",
                "message": sanitize_error_text(&err, &resolved.0),
            }));
            Vec::new()
        }
    };

    let _ = conn.close().await;

    let now = now_iso();
    let failed_all = errors.len() == 3;
    let error_summary = errors
        .iter()
        .filter_map(|e| {
            Some(format!(
                "{}: {}",
                e["kind"].as_str()?,
                e["message"].as_str()?
            ))
        })
        .collect::<Vec<_>>()
        .join("; ");

    let mut manifest = json!({
        "discoveredAt": now,
        "tools": tools,
        "resources": resources,
        "prompts": prompts,
        "errors": errors,
        "health": {
            "status": if failed_all { "failed" } else { "ok" },
            "checkedAt": now,
            "message": error_summary,
        },
    });
    if let Some(info) = server_info {
        manifest["serverInfo"] = info;
    }
    Ok(manifest)
}

pub async fn probe_connection(home: &Path, server: &Value, cancel: &CancellationToken) -> Value {
    match discover_manifest(home, server, cancel).await {
        Ok(manifest) => {
            let ok = manifest["health"]["status"] != "failed";
            let tools_count = manifest["tools"].as_array().map_or(0, Vec::len);
            let resources_count = manifest["resources"].as_array().map_or(0, Vec::len);
            let prompts_count = manifest["prompts"].as_array().map_or(0, Vec::len);
            json!({
                "state": if ok { "connected" } else { "failed" },
                "ok": ok,
                "manifest": manifest,
                "health": manifest["health"],
                "toolsCount": tools_count,
                "resourcesCount": resources_count,
                "promptsCount": prompts_count,
                "errors": manifest["errors"],
            })
        }
        Err(message) => {
            let safe_msg = sanitize_diagnostic_detail(&message);
            let checked_at = now_iso();
            if is_auth_required_code(&safe_msg) {
                json!({
                    "state": "needs_auth",
                    "ok": false,
                    "health": {
                        "status": "failed",
                        "checkedAt": checked_at,
                        "message": safe_msg,
                    },
                    "toolsCount": 0,
                    "resourcesCount": 0,
                    "promptsCount": 0,
                    "auth": {
                        "type": "oauth",
                        "message": "This MCP server requires authentication.",
                    },
                    "message": safe_msg,
                    "errors": [{ "kind": "auth", "message": safe_msg }],
                })
            } else {
                json!({
                    "state": "failed",
                    "ok": false,
                    "health": {
                        "status": "failed",
                        "checkedAt": checked_at,
                        "message": safe_msg,
                    },
                    "toolsCount": 0,
                    "resourcesCount": 0,
                    "promptsCount": 0,
                    "message": safe_msg,
                    "errors": [{ "kind": "connection", "message": safe_msg }],
                })
            }
        }
    }
}

pub fn probe_response(mut probe: Value, view: Value) -> Value {
    let connected = probe["state"] == "connected";
    let tool_count = probe["toolsCount"].as_u64().unwrap_or(0);
    if let Some(obj) = probe.as_object_mut() {
        obj.insert("success".into(), json!(connected));
        obj.insert("toolCount".into(), json!(tool_count));
        obj.insert("view".into(), view);
    }
    probe
}

pub fn persist_probe(home: &Path, server_id: &str, probe: &Value) -> Result<Value, String> {
    let store = McpRegistryStore::new(home);
    if probe["state"] == "connected" && probe["manifest"].is_object() {
        store
            .update_manifest(server_id, &probe["manifest"])
            .map_err(|e| e.code().to_owned())
    } else {
        store
            .update_health(server_id, &probe["health"])
            .map_err(|e| e.code().to_owned())
    }
}

pub async fn test_connection(
    home: &Path,
    params: &Value,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let server_id = params["serverId"]
        .as_str()
        .or_else(|| params["mcpId"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let server = if let Some(id) = server_id {
        McpRegistryStore::new(home)
            .get_server(id)
            .map_err(|e| e.code().to_owned())?
            .ok_or_else(|| "mcp_server_not_found".to_owned())?
    } else {
        params.clone()
    };

    let probe = probe_connection(home, &server, cancel).await;
    if let Some(id) = server_id {
        let _ = McpRegistryStore::new(home).update_health(id, &probe["health"]);
    }
    Ok(json!({
        "ok": probe["ok"],
        "health": probe["health"],
        "toolsCount": probe["toolsCount"],
        "resourcesCount": probe["resourcesCount"],
        "promptsCount": probe["promptsCount"],
        "errors": probe["errors"],
    }))
}

pub async fn refresh_manifest(
    home: &Path,
    server_id: &str,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let store = McpRegistryStore::new(home);
    let server = store
        .get_server(server_id)
        .map_err(|e| e.code().to_owned())?
        .ok_or_else(|| "mcp_server_not_found".to_owned())?;
    let id = server["id"].as_str().unwrap_or(server_id);
    let probe = probe_connection(home, &server, cancel).await;
    let view = persist_probe(home, id, &probe)?;
    Ok(probe_response(probe, view))
}

pub async fn connect_and_register(
    home: &Path,
    server_url: &str,
    server_name: &str,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let url = server_url.trim();
    let name = server_name.trim();
    if url.is_empty() || name.is_empty() {
        return Err("serverUrl and serverName are required".to_owned());
    }
    let parsed = Url::parse(url).map_err(|_| "mcp_url_invalid".to_owned())?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err("mcp_url_invalid".to_owned());
    }

    let store = McpRegistryStore::new(home);
    let view = store
        .upsert_server(&json!({
            "displayName": name,
            "name": name,
            "transport": "streamable_http",
            "url": url,
            "serverUrl": url,
            "auth": { "mode": "none" },
            "enabled": true,
        }))
        .map_err(|e| e.code().to_owned())?;
    let id = view["id"]
        .as_str()
        .ok_or_else(|| "mcp_server_not_found".to_owned())?
        .to_owned();
    let server = store
        .get_server(&id)
        .map_err(|e| e.code().to_owned())?
        .ok_or_else(|| "mcp_server_not_found".to_owned())?;
    let probe = probe_connection(home, &server, cancel).await;
    let refreshed = persist_probe(home, &id, &probe)?;
    Ok(probe_response(probe, refreshed))
}

pub async fn read_resource(
    home: &Path,
    server_id: &str,
    uri: &str,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let uri = uri.trim();
    if uri.is_empty() {
        return Err("MCP resource uri is required.".to_owned());
    }
    let server = McpRegistryStore::new(home)
        .get_server(server_id)
        .map_err(|e| e.code().to_owned())?
        .ok_or_else(|| "mcp_server_not_found".to_owned())?;
    let normalized = normalize_server_for_inspect(&server)?;
    let resolved = resolve_server_config(home, &normalized, cancel)
        .await
        .map_err(str::to_owned)?;
    let (peer, conn) = Connection::open_inspect(&resolved.0, cancel)
        .await
        .map_err(|code| sanitize_error_text(code, &resolved.0))?;
    let result = peer
        .read_resource(uri, cancel)
        .await
        .map(|val| peer.state.redact_value(val, &resolved.0))
        .map_err(|err| sanitize_error_text(&err, &resolved.0));
    let _ = conn.close().await;
    result
}

pub async fn get_prompt(
    home: &Path,
    server_id: &str,
    name: &str,
    args: Option<Map<String, Value>>,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("MCP prompt name is required.".to_owned());
    }
    let server = McpRegistryStore::new(home)
        .get_server(server_id)
        .map_err(|e| e.code().to_owned())?
        .ok_or_else(|| "mcp_server_not_found".to_owned())?;
    let normalized = normalize_server_for_inspect(&server)?;
    let resolved = resolve_server_config(home, &normalized, cancel)
        .await
        .map_err(str::to_owned)?;
    let (peer, conn) = Connection::open_inspect(&resolved.0, cancel)
        .await
        .map_err(|code| sanitize_error_text(code, &resolved.0))?;
    let result = peer
        .get_prompt(name, args, cancel)
        .await
        .map(|val| peer.state.redact_value(val, &resolved.0))
        .map_err(|err| sanitize_error_text(&err, &resolved.0));
    let _ = conn.close().await;
    result
}

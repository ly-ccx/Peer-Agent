//! Explicit native MCP credential management; never invokes a tool or grants it.
use crate::{
    CancellationToken,
    credentials::HelperClient,
    mcp_auth::{self, SensitiveConfig},
};
use peer_store::{
    McpCredentialBinding, McpCredentialStore, McpCredentialTransaction, McpRegistryStore,
};
use reqwest::Url;
use rmcp::transport::auth::{
    AuthorizationManager, AuthorizationRequest, AuthorizationSession, CredentialStore,
    InMemoryCredentialStore, OAuthClientConfig, StoredCredentials,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{future::Future, path::Path, sync::Arc, time::Duration};
mod callback;
mod epoch;
mod http;
pub(crate) use epoch::CredentialEpoch;

async fn bounded<T>(
    cancel: &CancellationToken,
    future: impl Future<Output = T>,
    seconds: u64,
) -> Result<T, &'static str> {
    tokio::select! {biased;_=cancel.cancelled()=>Err("CANCELLED"),value=tokio::time::timeout(Duration::from_secs(seconds),future)=>value.map_err(|_|"mcp_oauth_timeout")}
}
fn now_ms() -> Result<u64, &'static str> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|v| v.as_millis() as u64)
        .map_err(|_| "mcp_oauth_clock_invalid")
}
fn pinned_issuers(oauth: &serde_json::Value) -> Result<Vec<Url>, &'static str> {
    let cache = &oauth["discoveryState"];
    let mut result = Vec::new();
    for value in [
        oauth.get("nativeIssuer"),
        oauth.get("authorizationServerUrl"),
        cache.get("authorizationServerUrl"),
        cache["authorizationServerMetadata"].get("issuer"),
    ]
    .into_iter()
    .flatten()
    {
        if value.as_str() == Some("") {
            continue;
        }
        let raw = value.as_str().ok_or("mcp_oauth_issuer_invalid")?;
        let url = Url::parse(raw).map_err(|_| "mcp_oauth_issuer_invalid")?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err("mcp_oauth_issuer_invalid");
        }
        if result.first().is_some_and(|first| first != &url) {
            return Err("mcp_oauth_issuer_changed");
        }
        result.push(url);
    }
    Ok(result)
}
fn granted_scopes(
    oauth: &serde_json::Value,
    tokens: &serde_json::Value,
) -> Result<Vec<String>, &'static str> {
    if let Some(scope) = tokens.get("scope") {
        return Ok(scope
            .as_str()
            .ok_or("mcp_oauth_authorization_required")?
            .split_whitespace()
            .map(str::to_owned)
            .collect());
    }
    oauth["scopes"]
        .as_array()
        .filter(|v| v.iter().all(|s| s.is_string()))
        .map(|v| v.iter().map(|s| s.as_str().unwrap().to_owned()).collect())
        .ok_or("mcp_oauth_authorization_required")
}
struct Commit {
    registry_revision: String,
    binding: McpCredentialBinding,
    transaction: McpCredentialTransaction,
    payload: SensitiveConfig,
    memory: InMemoryCredentialStore,
    epoch: Option<CredentialEpoch>,
    refresh: bool,
}
struct Flow {
    commit: Commit,
    manager: AuthorizationManager,
}
impl Flow {
    async fn load(
        home: &Path,
        server: &str,
        cancel: &CancellationToken,
        recovery: bool,
        expected: Option<&McpCredentialBinding>,
        admission: Option<&crate::effect_admission::EffectAdmission>,
    ) -> Result<Self, &'static str> {
        let registry = McpRegistryStore::new(home).read().map_err(|e| e.code())?;
        let mut config = registry.server(server).ok_or("mcp_server_missing")?;
        if config["auth"]["mode"] != "oauth2" || config["transport"] == "stdio" {
            return Err("mcp_oauth_binding_required");
        }
        if config["transport"].is_null() {
            config["transport"] = json!("streamable_http");
        }
        let binding = mcp_auth::binding(home, &config)?.ok_or("mcp_oauth_binding_required")?;
        if expected
            .is_some_and(|v| v.revision != binding.revision || v.metadata != binding.metadata)
        {
            return Err("mcp_credential_changed");
        }
        let transaction = McpCredentialStore::new(home)
            .transaction(&binding)
            .map_err(|e| e.code())?;
        let payload = mcp_auth::load_payload(home, &binding, cancel).await?;
        let pins = pinned_issuers(&payload.0["oauth"])?;
        if admission.is_some() && pins.is_empty() {
            return Err("mcp_oauth_authorization_required");
        }
        if let Some(state) = payload.0.get("refreshState") {
            let known = state["schemaVersion"] == 1
                && state["previousTokens"].is_object()
                && state["operationId"].as_str().is_some_and(|id| {
                    uuid::Uuid::parse_str(id)
                        .is_ok_and(|u| u.get_version_num() == 4 && u.to_string() == id)
                });
            if !recovery || !known {
                return Err("mcp_oauth_recovery_required");
            }
        }
        let raw = config["url"]
            .as_str()
            .or_else(|| config["serverUrl"].as_str())
            .ok_or("mcp_url_invalid")?;
        let url = Url::parse(raw).map_err(|_| "mcp_url_invalid")?;
        let client =
            Arc::new(http::BoundedHttp::new(&url, cancel)?.with_admission(admission.cloned()));
        let challenge = bounded(cancel, client.challenge(&url), 30).await??;
        let mut manager = AuthorizationManager::new_with_oauth_http_client(raw, client)
            .await
            .map_err(|_| "mcp_oauth_config_invalid")?;
        let resolution = match bounded(
            cancel,
            manager.resolve_metadata_from_challenge(challenge.as_deref()),
            30,
        )
        .await?
        {
            Ok(res) => res,
            Err(_) => {
                let explicit_auth_url = payload.0["oauth"]["authorizationServerUrl"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let Some(auth_raw) = explicit_auth_url else {
                    return Err("mcp_oauth_discovery_failed");
                };
                let auth_url = Url::parse(auth_raw).map_err(|_| "mcp_oauth_issuer_invalid")?;
                let auth_client = Arc::new(
                    http::BoundedHttp::new(&auth_url, cancel)?.with_admission(admission.cloned()),
                );
                let fallback_mgr =
                    AuthorizationManager::new_with_oauth_http_client(auth_raw, auth_client)
                        .await
                        .map_err(|_| "mcp_oauth_config_invalid")?;
                bounded(cancel, fallback_mgr.resolve_metadata(), 30)
                    .await?
                    .map_err(|_| "mcp_oauth_discovery_failed")?
            }
        };
        let issuer = resolution
            .metadata
            .issuer
            .as_deref()
            .ok_or("mcp_oauth_issuer_missing")?;
        let actual = Url::parse(issuer).map_err(|_| "mcp_oauth_issuer_invalid")?;
        if pins.iter().any(|expected| expected != &actual) {
            return Err("mcp_oauth_issuer_changed");
        }
        let mut payload = payload;
        payload.0["oauth"]["nativeIssuer"] = json!(issuer);
        manager.set_metadata(resolution.metadata);
        let memory = InMemoryCredentialStore::new();
        manager.set_credential_store(memory.clone());
        Ok(Self {
            commit: Commit {
                registry_revision: registry.source_revision,
                binding,
                transaction,
                payload,
                memory,
                epoch: None,
                refresh: false,
            },
            manager,
        })
    }
    async fn client(
        &mut self,
        redirect: &str,
        cancel: &CancellationToken,
    ) -> Result<OAuthClientConfig, &'static str> {
        let oauth = &self.commit.payload.0["oauth"];
        let id = oauth["clientInformation"]["client_id"]
            .as_str()
            .filter(|v| !v.is_empty())
            .or_else(|| oauth["clientId"].as_str().filter(|v| !v.is_empty()));
        let mut scopes = if self.commit.refresh {
            granted_scopes(oauth, &oauth["tokens"])?
        } else {
            oauth["scopes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        if scopes.is_empty() && !self.commit.refresh {
            scopes = self.manager.select_initial_scopes(&[]).await;
        }
        let client = if let Some(id) = id {
            let mut config = OAuthClientConfig::new(id, redirect).with_scopes(scopes);
            if let Some(secret) = oauth["clientInformation"]["client_secret"]
                .as_str()
                .filter(|v| !v.is_empty())
                .or_else(|| oauth["clientSecret"].as_str().filter(|v| !v.is_empty()))
            {
                config = config.with_client_secret(secret);
            }
            config
        } else {
            let refs = scopes.iter().map(String::as_str).collect::<Vec<_>>();
            bounded(
                cancel,
                self.manager
                    .register_client("Peer native CLI", redirect, &refs),
                30,
            )
            .await?
            .map_err(|_| "mcp_oauth_registration_failed")?
        };
        self.commit.payload.0["oauth"]["clientInformation"] =
            json!({"client_id":client.client_id,"client_secret":client.client_secret});
        self.commit.payload.0["oauth"]["clientId"] = json!(client.client_id);
        self.commit.payload.0["oauth"]["redirectUrl"] = json!(redirect);
        Ok(client)
    }
}
impl Commit {
    async fn save(
        mut self,
        home: &Path,
        cancel: &CancellationToken,
    ) -> Result<zeroize::Zeroizing<Vec<String>>, &'static str> {
        if McpRegistryStore::new(home)
            .read()
            .map_err(|e| e.code())?
            .source_revision
            != self.registry_revision
        {
            return Err("mcp_oauth_binding_changed");
        }
        let stored = self
            .memory
            .load()
            .await
            .map_err(|_| "mcp_oauth_store_failed")?
            .ok_or("mcp_oauth_token_missing")?;
        let mut tokens = SensitiveConfig(
            serde_json::to_value(stored.token_response.ok_or("mcp_oauth_token_missing")?)
                .map_err(|_| "mcp_oauth_token_invalid")?,
        );
        if self.refresh {
            let previous = &self.payload.0["refreshState"]["previousTokens"];
            let expected = granted_scopes(&self.payload.0["oauth"], previous)?;
            if let Some(scope) = tokens.0.get("scope") {
                let returned: std::collections::BTreeSet<_> = scope
                    .as_str()
                    .ok_or("mcp_oauth_scope_changed")?
                    .split_whitespace()
                    .collect();
                let expected: std::collections::BTreeSet<_> =
                    expected.iter().map(String::as_str).collect();
                if returned != expected {
                    return Err("mcp_oauth_scope_changed");
                }
            } else if previous.get("scope").is_some() {
                tokens.0["scope"] = previous["scope"].clone();
            }
            if tokens.0.get("refresh_token").is_none() && previous.get("refresh_token").is_some() {
                tokens.0["refresh_token"] = previous["refresh_token"].clone();
            }
        }
        if let Some(seconds) = tokens.0["expires_in"].as_u64() {
            let expires = stored
                .token_received_at
                .unwrap_or(now_ms()? / 1000)
                .checked_mul(1000)
                .and_then(|v| seconds.checked_mul(1000).and_then(|s| v.checked_add(s)))
                .filter(|v| *v <= 9007199254740991)
                .ok_or("mcp_oauth_token_invalid")?;
            tokens.0["expires_at"] = json!(expires);
        }
        self.payload.0["oauth"]["tokens"] = tokens.0.take();
        if !self.refresh && !stored.granted_scopes.is_empty() {
            self.payload.0["oauth"]["scopes"] = json!(stored.granted_scopes);
        }
        self.payload.0["oauth"]["codeVerifier"] = json!("");
        self.payload
            .0
            .as_object_mut()
            .unwrap()
            .remove("refreshState");
        let protection = oauth_secrets(&self.payload.0["oauth"]);
        let metadata = self.stage(home, cancel).await?;
        // Commit cannot be cancelled after rename; an uncertain receipt preserves it.
        let binding = self.transaction.commit(metadata).map_err(|e| e.code())?;
        if let Some(epoch) = &self.epoch {
            epoch.published(&self.binding.revision, &binding)?;
        }
        Ok(protection)
    }
    async fn reserve_refresh(
        &mut self,
        home: &Path,
        cancel: &CancellationToken,
    ) -> Result<(), &'static str> {
        let previous = self.payload.0["oauth"]
            .as_object_mut()
            .ok_or("mcp_oauth_token_invalid")?
            .remove("tokens")
            .ok_or("mcp_oauth_token_invalid")?;
        self.payload.0["refreshState"] = json!({
            "schemaVersion":1,"operationId":uuid::Uuid::new_v4().to_string(),
            "previousTokens":previous
        });
        let mut metadata = self.stage(home, cancel).await?;
        metadata["oauth"]["tokenStatus"] = json!("recovery_required");
        let binding = self.transaction.publish(metadata).map_err(|e| e.code())?;
        if let Some(epoch) = &self.epoch {
            epoch.published(&self.binding.revision, &binding)?;
        }
        self.binding = binding;
        Ok(())
    }
    async fn stage(
        &mut self,
        home: &Path,
        cancel: &CancellationToken,
    ) -> Result<serde_json::Value, &'static str> {
        let raw = zeroize::Zeroizing::new(
            serde_json::to_string(&self.payload.0).map_err(|_| "mcp_oauth_token_invalid")?,
        );
        if raw.len() > 262144 {
            return Err("mcp_credential_limit");
        }
        drop(SensitiveConfig(
            peer_protocol::decode_json_bounded(
                raw.as_bytes(),
                peer_protocol::JsonLimits {
                    bytes: 262144,
                    nodes: 8192,
                    depth: 32,
                    string_bytes: 262144,
                },
            )
            .map_err(|_| "mcp_credential_limit")?
            .value,
        ));
        let key = format!(
            "mcp/{:x}/{}",
            Sha256::digest(
                self.binding.metadata["credentialRef"]
                    .as_str()
                    .ok_or("mcp_credential_invalid")?
                    .as_bytes()
            ),
            uuid::Uuid::new_v4()
        );
        let client = HelperClient::for_home(home).map_err(|_| "credential_helper_unavailable")?;
        client.set(&key, &raw, cancel).await.map_err(|_| {
            if cancel.is_cancelled() {
                "CANCELLED"
            } else {
                "mcp_credential_unavailable"
            }
        })?;
        let actual = client
            .get(&key, cancel)
            .await
            .map_err(|_| {
                if cancel.is_cancelled() {
                    "CANCELLED"
                } else {
                    "mcp_credential_unavailable"
                }
            })?
            .ok_or("mcp_credential_verification_failed")?;
        let difference = actual
            .expose()
            .bytes()
            .zip(raw.bytes())
            .fold(0u8, |v, (a, b)| v | (a ^ b));
        if actual.expose().len() != raw.len() || difference != 0 {
            return Err("mcp_credential_verification_failed");
        }
        let oauth = &self.payload.0["oauth"];
        let mut metadata = self.binding.metadata.clone();
        metadata["vaultKey"] = json!(key);
        metadata["storage"] = json!("vault");
        let now = time::OffsetDateTime::from_unix_timestamp((now_ms()? / 1000) as i64)
            .map_err(|_| "mcp_oauth_clock_invalid")?;
        metadata["updatedAt"] = json!(
            now.format(&time::format_description::well_known::Rfc3339)
                .map_err(|_| "mcp_oauth_clock_invalid")?
        );
        metadata["oauth"] = json!({"authorizationServerUrl":oauth["nativeIssuer"],"clientId":oauth["clientId"],"clientSecretConfigured":oauth["clientInformation"]["client_secret"].as_str().is_some_and(|v|!v.is_empty()),"scopes":oauth["scopes"],"redirectUrl":oauth["redirectUrl"],"tokenStatus":"available"});
        if let Some(ms) = oauth["tokens"]["expires_at"].as_u64() {
            let expiry = time::OffsetDateTime::from_unix_timestamp((ms / 1000) as i64)
                .map_err(|_| "mcp_oauth_token_invalid")?;
            metadata["oauth"]["expiresAt"] = json!(
                expiry
                    .format(&time::format_description::well_known::Rfc3339)
                    .map_err(|_| "mcp_oauth_token_invalid")?
            );
        }
        if McpRegistryStore::new(home)
            .read()
            .map_err(|e| e.code())?
            .source_revision
            != self.registry_revision
        {
            return Err("mcp_oauth_binding_changed");
        }
        Ok(metadata)
    }
}

/// Browser navigation remains a human action; callback has one owned listener.
pub async fn authorize(
    home: &Path,
    server: &str,
    cancel: &CancellationToken,
    on_url: impl FnOnce(&str) -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    let mut flow = Flow::load(home, server, cancel, true, None, None).await?;
    let oauth = &flow.commit.payload.0["oauth"];
    let has_client = [&oauth["clientId"], &oauth["clientInformation"]["client_id"]]
        .iter()
        .any(|v| v.as_str().is_some_and(|v| !v.is_empty()));
    // Existing Desktop preregistrations use this exact callback when omitted.
    // New DCR can register a freshly bound loopback port.
    let configured = oauth["redirectUrl"]
        .as_str()
        .filter(|v| !v.is_empty())
        .unwrap_or(if has_client {
            "http://127.0.0.1:33418/mcp/oauth/callback"
        } else {
            ""
        });
    let (listener, redirect) = callback::listen(configured).await?;
    let config = flow.client(&redirect, cancel).await?;
    let mut request = AuthorizationRequest::new(&redirect)
        .with_initial_scope_selection()
        .with_preregistered_client(&config.client_id)
        .with_scopes(config.scopes.iter().map(String::as_str));
    if let Some(secret) = config.client_secret {
        request = request.with_client_secret(secret);
    }
    let session = bounded(cancel, AuthorizationSession::new(flow.manager, request), 30)
        .await?
        .map_err(|_| "mcp_oauth_authorization_failed")?;
    on_url(session.get_authorization_url())?;
    let callback =
        callback::wait(listener, &redirect, session.get_authorization_url(), cancel).await?;
    bounded(cancel, session.handle_callback_url(&callback), 30)
        .await?
        .map_err(|_| "mcp_oauth_callback_rejected")?;
    flow.commit.save(home, cancel).await.map(|_| ())
}

/// Active shell-agnostic MCP OAuth2 PKCE session prepared by `peer-native`.
/// Holds the bound loopback listener and `DirectoryLock` until callback, manual
/// finish, timeout, or cancellation drops them cleanly.
pub struct InteractiveOAuthSession {
    authorization_url: String,
    state: String,
    redirect: String,
    listener: tokio::net::TcpListener,
    session: AuthorizationSession,
    commit: Commit,
}

impl InteractiveOAuthSession {
    pub fn authorization_url(&self) -> &str {
        &self.authorization_url
    }

    pub fn state(&self) -> &str {
        &self.state
    }
}

/// Detached manual-completion handle retained after a loopback timeout so the
/// user can still paste a callback URL or raw authorization code via
/// `classic.mcp.oauth_finish` without holding the directory lock or TCP port.
pub struct DeferredManualOAuth {
    session: AuthorizationSession,
    memory: InMemoryCredentialStore,
    registry_revision: String,
    binding: McpCredentialBinding,
    payload: SensitiveConfig,
    state: String,
}

impl DeferredManualOAuth {
    pub async fn complete(
        self,
        home: &Path,
        input: zeroize::Zeroizing<String>,
        cancel: &CancellationToken,
    ) -> Result<(), &'static str> {
        let transaction = McpCredentialStore::new(home)
            .transaction(&self.binding)
            .map_err(|e| e.code())?;
        exchange_manual_or_callback(&self.session, &input, &self.state, cancel).await?;
        let commit = Commit {
            registry_revision: self.registry_revision,
            binding: self.binding,
            transaction,
            payload: self.payload,
            memory: self.memory,
            epoch: None,
            refresh: false,
        };
        commit.save(home, cancel).await.map(|_| ())
    }
}

fn extract_state_param(authorization_url: &str) -> Result<String, &'static str> {
    let parsed = Url::parse(authorization_url).map_err(|_| "mcp_oauth_url_invalid")?;
    let states: Vec<_> = parsed.query_pairs().filter(|(k, _)| k == "state").collect();
    if states.len() != 1 || states[0].1.is_empty() {
        return Err("mcp_oauth_state_missing");
    }
    Ok(states[0].1.as_ref().to_owned())
}

async fn exchange_manual_or_callback(
    session: &AuthorizationSession,
    input: &zeroize::Zeroizing<String>,
    expected_state: &str,
    cancel: &CancellationToken,
) -> Result<(), &'static str> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("mcp_oauth_code_required");
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        bounded(cancel, session.handle_callback_url(trimmed), 30)
            .await?
            .map_err(|_| "mcp_oauth_callback_rejected")?;
    } else {
        bounded(cancel, session.handle_callback(trimmed, expected_state), 30)
            .await?
            .map_err(|_| "mcp_oauth_callback_rejected")?;
    }
    Ok(())
}

/// Prepare an interactive MCP OAuth2 PKCE flow: validates server config,
/// performs discovery/DCR, binds the loopback HTTP callback listener, and
/// returns the authorization URL without depending on any desktop shell.
pub async fn prepare_interactive(
    home: &Path,
    server: &str,
    cancel: &CancellationToken,
) -> Result<InteractiveOAuthSession, &'static str> {
    let Some(config) = McpRegistryStore::new(home)
        .get_server(server)
        .map_err(|e| e.code())?
    else {
        return Err("mcp_server_not_found");
    };
    if config["transport"] == "stdio" {
        return Err("MCP_OAUTH_UNSUPPORTED_TRANSPORT");
    }
    if config["auth"]["mode"] != "oauth2" {
        return Err("MCP_OAUTH_NOT_CONFIGURED");
    }
    let mut flow = Flow::load(home, server, cancel, true, None, None)
        .await
        .map_err(|code| match code {
            "mcp_oauth_binding_required" | "mcp_credential_missing" => "MCP_OAUTH_NOT_CONFIGURED",
            "mcp_oauth_discovery_failed" => "MCP_OAUTH_DISCOVERY_FAILED",
            other => other,
        })?;
    let oauth = &flow.commit.payload.0["oauth"];
    let has_client = [&oauth["clientId"], &oauth["clientInformation"]["client_id"]]
        .iter()
        .any(|v| v.as_str().is_some_and(|v| !v.is_empty()));
    let configured = oauth["redirectUrl"]
        .as_str()
        .filter(|v| !v.is_empty())
        .unwrap_or(if has_client {
            "http://127.0.0.1:33418/mcp/oauth/callback"
        } else {
            ""
        });
    let (listener, redirect) = callback::listen(configured).await?;
    let client_cfg = flow.client(&redirect, cancel).await?;
    let mut request = AuthorizationRequest::new(&redirect)
        .with_initial_scope_selection()
        .with_preregistered_client(&client_cfg.client_id)
        .with_scopes(client_cfg.scopes.iter().map(String::as_str));
    if let Some(secret) = client_cfg.client_secret {
        request = request.with_client_secret(secret);
    }
    let session = bounded(cancel, AuthorizationSession::new(flow.manager, request), 30)
        .await?
        .map_err(|_| "mcp_oauth_authorization_failed")?;
    let authorization_url = session.get_authorization_url().to_owned();
    let state = extract_state_param(&authorization_url)?;
    Ok(InteractiveOAuthSession {
        authorization_url,
        state,
        redirect,
        listener,
        session,
        commit: flow.commit,
    })
}

/// Complete an interactive MCP OAuth2 session by racing the loopback HTTP
/// callback against a manual code/URL channel (`classic.mcp.oauth_finish`) and
/// cancellation. Drops the TCP listener immediately upon settlement.
pub async fn complete_interactive(
    interactive: InteractiveOAuthSession,
    home: &Path,
    mut manual_rx: tokio::sync::oneshot::Receiver<zeroize::Zeroizing<String>>,
    cancel: &CancellationToken,
) -> Result<(), (Option<Box<DeferredManualOAuth>>, &'static str)> {
    let InteractiveOAuthSession {
        authorization_url,
        state,
        redirect,
        listener,
        session,
        commit,
    } = interactive;

    enum Input {
        Callback(Result<zeroize::Zeroizing<String>, &'static str>),
        Manual(zeroize::Zeroizing<String>),
        Cancelled,
    }

    let input = {
        let cb = callback::wait_interactive(listener, &redirect, &authorization_url, cancel);
        tokio::pin!(cb);
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Input::Cancelled,
            manual = &mut manual_rx => match manual {
                Ok(val) => Input::Manual(val),
                Err(_) => Input::Callback(cb.await),
            },
            res = &mut cb => Input::Callback(res),
        }
    };
    // `listener` has been moved into `cb` and dropped here, releasing the port.

    match input {
        Input::Cancelled => Err((None, "CANCELLED")),
        Input::Callback(Err("mcp_oauth_timeout")) => {
            // Release directory lock while preserving the PKCE session for manual finish.
            let Commit {
                registry_revision,
                binding,
                transaction,
                payload,
                memory,
                ..
            } = commit;
            drop(transaction);
            Err((
                Some(Box::new(DeferredManualOAuth {
                    session,
                    memory,
                    registry_revision,
                    binding,
                    payload,
                    state,
                })),
                "mcp_oauth_timeout",
            ))
        }
        Input::Callback(Err(code)) => Err((None, code)),
        Input::Callback(Ok(callback_url)) => {
            if let Err(code) = bounded(cancel, session.handle_callback_url(&callback_url), 30)
                .await
                .and_then(|r| r.map_err(|_| "mcp_oauth_callback_rejected"))
            {
                return Err((None, code));
            }
            commit
                .save(home, cancel)
                .await
                .map(|_| ())
                .map_err(|code| (None, code))
        }
        Input::Manual(manual_input) => {
            if let Err(code) =
                exchange_manual_or_callback(&session, &manual_input, &state, cancel).await
            {
                return Err((None, code));
            }
            commit
                .save(home, cancel)
                .await
                .map(|_| ())
                .map_err(|code| (None, code))
        }
    }
}

/// Explicit refresh never replays a tool, initialize, or authorization code.
pub async fn refresh(
    home: &Path,
    server: &str,
    cancel: &CancellationToken,
) -> Result<(), &'static str> {
    let flow = Flow::load(home, server, cancel, false, None, None).await?;
    refresh_flow(flow, home, cancel).await.map(|_| ())
}

pub(crate) async fn refresh_runtime(
    home: &Path,
    server: &str,
    binding: &McpCredentialBinding,
    epoch: &CredentialEpoch,
    admission: &crate::effect_admission::EffectAdmission,
    cancel: &CancellationToken,
) -> Result<zeroize::Zeroizing<Vec<String>>, &'static str> {
    epoch.check()?;
    admission.check().await.map_err(|e| e.0)?;
    let mut flow = Flow::load(home, server, cancel, false, Some(binding), Some(admission)).await?;
    epoch.check()?;
    let oauth = &flow.commit.payload.0["oauth"];
    let mut protection = oauth_secrets(oauth);
    granted_scopes(oauth, &oauth["tokens"])?;
    if [
        oauth["clientId"].as_str(),
        oauth["clientInformation"]["client_id"].as_str(),
    ]
    .into_iter()
    .flatten()
    .all(str::is_empty)
    {
        return Err("mcp_oauth_authorization_required");
    }
    flow.commit.epoch = Some(epoch.clone());
    protection.extend(refresh_flow(flow, home, cancel).await?.iter().cloned());
    epoch.check()?;
    Ok(protection)
}

async fn refresh_flow(
    mut flow: Flow,
    home: &Path,
    cancel: &CancellationToken,
) -> Result<zeroize::Zeroizing<Vec<String>>, &'static str> {
    if flow.commit.payload.0["oauth"]["tokens"]["refresh_token"]
        .as_str()
        .is_none_or(|s| s.is_empty())
    {
        return Err("mcp_oauth_authorization_required");
    }
    let redirect = flow.commit.payload.0["oauth"]["redirectUrl"]
        .as_str()
        .filter(|v| !v.is_empty())
        .unwrap_or("http://127.0.0.1/mcp/oauth/callback")
        .to_owned();
    flow.commit.refresh = true;
    let config = flow.client(&redirect, cancel).await?;
    flow.manager
        .configure_client(config.clone())
        .map_err(|_| "mcp_oauth_config_invalid")?;
    let mut tokens = flow.commit.payload.0["oauth"]["tokens"].clone();
    if tokens.get("token_type").is_none() {
        tokens["token_type"] = json!("Bearer");
    }
    let token = serde_json::from_value(tokens).map_err(|_| "mcp_oauth_token_invalid")?;
    let stored = StoredCredentials::new(
        config.client_id,
        Some(token),
        config.scopes,
        Some(now_ms()? / 1000),
    )
    .with_issuer(
        flow.commit.payload.0["oauth"]["nativeIssuer"]
            .as_str()
            .map(str::to_owned),
    );
    flow.commit
        .memory
        .save(stored)
        .await
        .map_err(|_| "mcp_oauth_store_failed")?;
    flow.commit.reserve_refresh(home, cancel).await?;
    bounded(cancel, flow.manager.refresh_token(), 30)
        .await?
        .map_err(|_| "mcp_oauth_refresh_failed")?;
    flow.commit.save(home, cancel).await
}
fn oauth_secrets(oauth: &serde_json::Value) -> zeroize::Zeroizing<Vec<String>> {
    zeroize::Zeroizing::new(
        [
            &oauth["tokens"]["access_token"],
            &oauth["tokens"]["refresh_token"],
            &oauth["clientSecret"],
            &oauth["clientInformation"]["client_secret"],
        ]
        .into_iter()
        .filter_map(|v| v.as_str())
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .collect(),
    )
}

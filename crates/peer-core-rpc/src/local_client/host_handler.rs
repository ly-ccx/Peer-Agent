//! Minimal asynchronous reverse host request handler (`host.*`), typed
//! capability declaration builder, and event parsers for [`super::LocalCoreEvent`].
//!
//! Covers all 6 reverse `host.*` desktop interaction categories in Peer Core:
//! 1. `host.ping` (built-in liveness & surface identity probe)
//! 2. `host.openExternal` (open verified URLs in OS browser)
//! 3. `host.notification.show` (Core-pushed notifications + optional reverse request handler)
//! 4. `host.browser.*` (optional capability-negotiated browser reverse methods)
//! 5. `host.capability.execute` (typed external capability execution backed by
//!    [`DesktopExternalCapabilities`] so unregistered capabilities are never advertised)
//! 6. `host.lease` / `host.yield` (workspace host lease / yield coordination hooks and
//!    [`HostLeaseEvent`] parser)

use crate::protocol::{ExternalCapabilityManifest, MAX_EXTERNAL_CAPABILITIES, RpcError};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    pin::Pin,
    sync::Arc,
};

/// Boxed future returned by [`ReverseHostHandler::handle`].
pub type ReverseHostFuture = Pin<Box<dyn Future<Output = Result<Value, RpcError>> + Send>>;

/// Asynchronous callback invoked for `host.openExternal`.
pub type OpenExternalCallback =
    Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = Result<(), RpcError>> + Send>> + Send + Sync>;

/// Asynchronous callback invoked for `host.notification.show` reverse requests.
pub type NotificationShowCallback = Arc<
    dyn Fn(HostNotificationEvent) -> Pin<Box<dyn Future<Output = Result<(), RpcError>> + Send>>
        + Send
        + Sync,
>;

/// Asynchronous callback for a custom reverse `host.*` method (such as `host.browser.*`).
pub type CustomHostMethodCallback = Arc<dyn Fn(Value) -> ReverseHostFuture + Send + Sync>;

/// Asynchronous prefix callback for `host.browser.<action>` reverse requests.
pub type BrowserHostCallback = Arc<dyn Fn(String, Value) -> ReverseHostFuture + Send + Sync>;

/// Strongly typed request payload sent by Peer Core on `host.capability.execute`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostCapabilityExecuteRequest {
    pub tool_call_id: String,
    pub capability_id: String,
    pub alias: String,
    #[serde(default)]
    pub arguments: Value,
    #[serde(default)]
    pub conversation_id: Option<String>,
    #[serde(default)]
    pub workspace_path: Option<String>,
}

/// Strongly typed response payload returned by the host for `host.capability.execute`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostCapabilityExecuteResult {
    pub status: String,
    pub output: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl HostCapabilityExecuteResult {
    pub fn success(output: Value) -> Self {
        Self {
            status: "success".to_owned(),
            output,
            error: None,
        }
    }

    pub fn denied(message: impl Into<String>) -> Self {
        let msg = message.into();
        Self {
            status: "denied".to_owned(),
            output: json!({ "error": msg }),
            error: Some(msg),
        }
    }

    pub fn failed(message: impl Into<String>) -> Self {
        let msg = message.into();
        Self {
            status: "failed".to_owned(),
            output: json!({ "error": msg }),
            error: Some(msg),
        }
    }
}

/// Asynchronous callback for `host.capability.execute`.
pub type CapabilityExecuteCallback = Arc<
    dyn Fn(
            HostCapabilityExecuteRequest,
        )
            -> Pin<Box<dyn Future<Output = Result<HostCapabilityExecuteResult, RpcError>> + Send>>
        + Send
        + Sync,
>;

/// Builder for the exact `externalCapabilities` list declared in `core.initialize`.
///
/// Follows honest subtraction: starts empty and only emits capabilities explicitly
/// validated and registered by the host shell.
#[derive(Debug, Clone, Default)]
pub struct DesktopExternalCapabilities {
    manifests: Vec<ExternalCapabilityManifest>,
    aliases: HashSet<String>,
}

impl DesktopExternalCapabilities {
    pub fn new() -> Self {
        Self::default()
    }

    /// Validates and registers an external capability manifest. Rejects invalid or
    /// duplicate aliases and enforces `MAX_EXTERNAL_CAPABILITIES`.
    pub fn register(
        &mut self,
        manifest: ExternalCapabilityManifest,
    ) -> Result<&mut Self, RpcError> {
        manifest.validate()?;
        if self.aliases.contains(&manifest.alias) {
            return Err(RpcError::invalid_params(format!(
                "Duplicate external capability alias: {}",
                manifest.alias
            )));
        }
        if self.manifests.len() >= MAX_EXTERNAL_CAPABILITIES {
            return Err(RpcError::invalid_params(format!(
                "externalCapabilities exceeds limit ({MAX_EXTERNAL_CAPABILITIES})"
            )));
        }
        self.aliases.insert(manifest.alias.clone());
        self.manifests.push(manifest);
        Ok(self)
    }

    /// Returns the number of registered external capabilities.
    pub fn len(&self) -> usize {
        self.manifests.len()
    }

    /// Returns `true` when no external capabilities are declared.
    pub fn is_empty(&self) -> bool {
        self.manifests.is_empty()
    }

    /// Returns a slice of registered capability manifests.
    pub fn as_slice(&self) -> &[ExternalCapabilityManifest] {
        &self.manifests
    }

    /// Consumes the builder into the validated vector for `core.initialize`.
    pub fn build(self) -> Vec<ExternalCapabilityManifest> {
        self.manifests
    }
}

/// Asynchronous reverse-RPC handler invoked when Peer Core sends a request
/// (such as `host.ping`, `host.openExternal`, `host.notification.show`,
/// `host.browser.*`, `host.capability.execute`, or `host.lease` / `host.yield`)
/// back to the host shell.
///
/// The client reader loop dispatches calls onto separate Tokio tasks so handler
/// execution never blocks inbound responses or causes bidirectional deadlocks.
pub trait ReverseHostHandler: Send + Sync + 'static {
    fn handle(&self, method: &str, params: Value) -> ReverseHostFuture;
}

/// Default reverse host handler covering all 6 desktop `host.*` interaction categories.
///
/// Unregistered reverse methods fail closed with JSON-RPC `-32601 Method not found`
/// (or `-32010` for unconfigured `host.openExternal`), and [`Self::external_capabilities`]
/// strictly reflects only registered capability executors.
#[derive(Clone)]
pub struct DefaultReverseHostHandler {
    surface: String,
    open_external: Option<OpenExternalCallback>,
    notification_show: Option<NotificationShowCallback>,
    browser_handler: Option<BrowserHostCallback>,
    capability_handlers: HashMap<String, CapabilityExecuteCallback>,
    declared_capabilities: DesktopExternalCapabilities,
    lease_handler: Option<CustomHostMethodCallback>,
    yield_handler: Option<CustomHostMethodCallback>,
    custom_handlers: HashMap<String, CustomHostMethodCallback>,
}

impl Default for DefaultReverseHostHandler {
    fn default() -> Self {
        Self::new()
    }
}

impl DefaultReverseHostHandler {
    /// Creates a handler with `host.ping` enabled and `"native-desktop"` surface identity.
    pub fn new() -> Self {
        Self {
            surface: "native-desktop".to_owned(),
            open_external: None,
            notification_show: None,
            browser_handler: None,
            capability_handlers: HashMap::new(),
            declared_capabilities: DesktopExternalCapabilities::new(),
            lease_handler: None,
            yield_handler: None,
            custom_handlers: HashMap::new(),
        }
    }

    /// Sets the `surface` identifier returned by `host.ping`.
    pub fn with_surface(mut self, surface: impl Into<String>) -> Self {
        self.surface = surface.into();
        self
    }

    /// Registers an async callback for `host.openExternal`.
    pub fn with_open_external<F, Fut>(mut self, callback: F) -> Self
    where
        F: Fn(String) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), RpcError>> + Send + 'static,
    {
        self.open_external = Some(Arc::new(move |url| Box::pin(callback(url))));
        self
    }

    /// Registers a typed async callback for `host.notification.show` reverse requests.
    pub fn with_notification_show<F, Fut>(mut self, callback: F) -> Self
    where
        F: Fn(HostNotificationEvent) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), RpcError>> + Send + 'static,
    {
        self.notification_show = Some(Arc::new(move |event| Box::pin(callback(event))));
        self
    }

    /// Registers a single `host.browser.<action>` reverse method.
    pub fn with_browser_method<F, Fut>(
        mut self,
        action: &str,
        callback: F,
    ) -> Result<Self, RpcError>
    where
        F: Fn(Value) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Value, RpcError>> + Send + 'static,
    {
        let trimmed = action.trim();
        if trimmed.is_empty()
            || trimmed
                .bytes()
                .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
        {
            return Err(RpcError::invalid_params(
                "host.browser action suffix must be non-empty without whitespace",
            ));
        }
        let full = format!("host.browser.{trimmed}");
        self.custom_handlers
            .insert(full, Arc::new(move |params| Box::pin(callback(params))));
        Ok(self)
    }

    /// Registers a prefix dispatcher for all `host.browser.<action>` reverse requests
    /// that do not have a more specific `with_browser_method` override.
    pub fn with_browser_handler<F, Fut>(mut self, callback: F) -> Self
    where
        F: Fn(String, Value) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Value, RpcError>> + Send + 'static,
    {
        self.browser_handler = Some(Arc::new(move |action, params| {
            Box::pin(callback(action, params))
        }));
        self
    }

    /// Registers both the validated [`ExternalCapabilityManifest`] and its typed
    /// `host.capability.execute` handler atomically so declared capabilities always
    /// match executable handlers.
    pub fn with_capability<F, Fut>(
        mut self,
        manifest: ExternalCapabilityManifest,
        callback: F,
    ) -> Result<Self, RpcError>
    where
        F: Fn(HostCapabilityExecuteRequest) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<HostCapabilityExecuteResult, RpcError>> + Send + 'static,
    {
        let alias = manifest.alias.clone();
        self.declared_capabilities.register(manifest)?;
        self.capability_handlers
            .insert(alias, Arc::new(move |req| Box::pin(callback(req))));
        Ok(self)
    }

    /// Registers an async callback for `host.lease` coordination requests.
    pub fn with_lease_handler<F, Fut>(mut self, callback: F) -> Self
    where
        F: Fn(Value) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Value, RpcError>> + Send + 'static,
    {
        self.lease_handler = Some(Arc::new(move |params| Box::pin(callback(params))));
        self
    }

    /// Registers an async callback for `host.yield` coordination requests.
    pub fn with_yield_handler<F, Fut>(mut self, callback: F) -> Self
    where
        F: Fn(Value) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Value, RpcError>> + Send + 'static,
    {
        self.yield_handler = Some(Arc::new(move |params| Box::pin(callback(params))));
        self
    }

    /// Registers an async callback for an optional capability-negotiated reverse method
    /// (for example `host.browser.open`).
    pub fn with_method<F, Fut>(mut self, method: impl Into<String>, callback: F) -> Self
    where
        F: Fn(Value) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Value, RpcError>> + Send + 'static,
    {
        self.custom_handlers.insert(
            method.into(),
            Arc::new(move |params| Box::pin(callback(params))),
        );
        self
    }

    /// Returns the exact external capabilities registered on this handler for
    /// `core.initialize` (`externalCapabilities`). Unregistered capabilities are
    /// never advertised.
    pub fn external_capabilities(&self) -> Vec<ExternalCapabilityManifest> {
        self.declared_capabilities.as_slice().to_vec()
    }

    /// Returns the sorted list of reverse `host.*` categories/methods actively
    /// registered on this handler.
    pub fn registered_host_methods(&self) -> Vec<String> {
        let mut methods = vec!["host.ping".to_owned()];
        if self.open_external.is_some() {
            methods.push("host.openExternal".to_owned());
        }
        if self.notification_show.is_some() {
            methods.push(peer_contract::registry::HOST_NOTIFICATION_SHOW.to_owned());
        }
        if self.browser_handler.is_some() {
            methods.push("host.browser.*".to_owned());
        }
        if !self.capability_handlers.is_empty() {
            methods.push("host.capability.execute".to_owned());
        }
        if self.lease_handler.is_some() {
            methods.push("host.lease".to_owned());
        }
        if self.yield_handler.is_some() {
            methods.push("host.yield".to_owned());
        }
        for key in self.custom_handlers.keys() {
            methods.push(key.clone());
        }
        methods.sort();
        methods.dedup();
        methods
    }
}

impl ReverseHostHandler for DefaultReverseHostHandler {
    fn handle(&self, method: &str, params: Value) -> ReverseHostFuture {
        if method == "host.ping" {
            let surface = self.surface.clone();
            return Box::pin(async move { Ok(json!({ "ok": true, "surface": surface })) });
        }

        if method == "host.openExternal" {
            let url = params
                .get("url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|u| !u.is_empty())
                .map(str::to_owned);
            let Some(url) = url else {
                return Box::pin(async {
                    Err(RpcError::invalid_params(
                        "host.openExternal requires a non-empty string 'url'",
                    ))
                });
            };
            let Some(handler) = self.open_external.clone() else {
                return Box::pin(async {
                    Err(RpcError::host_call_failed(
                        "host.openExternal is not configured on this host",
                        None,
                    ))
                });
            };
            return Box::pin(async move {
                handler(url).await?;
                Ok(json!({ "ok": true }))
            });
        }

        if method == peer_contract::registry::HOST_NOTIFICATION_SHOW {
            let Some(handler) = self.notification_show.clone() else {
                return Box::pin(async {
                    Err(RpcError::method_not_found(
                        peer_contract::registry::HOST_NOTIFICATION_SHOW,
                    ))
                });
            };
            let Some(event) = HostNotificationEvent::from_notification(method, &params) else {
                return Box::pin(async {
                    Err(RpcError::invalid_params(
                        "host.notification.show requires non-empty string 'id' and 'title'",
                    ))
                });
            };
            return Box::pin(async move {
                handler(event).await?;
                Ok(json!({ "ok": true }))
            });
        }

        if method == "host.capability.execute" {
            let req: HostCapabilityExecuteRequest = match serde_json::from_value(params) {
                Ok(req) => req,
                Err(err) => {
                    let msg = format!("invalid host.capability.execute params: {err}");
                    return Box::pin(async move { Err(RpcError::invalid_params(msg)) });
                }
            };
            let Some(handler) = self.capability_handlers.get(&req.alias).cloned() else {
                let alias = req.alias;
                return Box::pin(async move {
                    Err(RpcError::method_not_found(&format!(
                        "host.capability.execute:{alias}"
                    )))
                });
            };
            return Box::pin(async move {
                let result = handler(req).await?;
                serde_json::to_value(result).map_err(|err| {
                    RpcError::host_call_failed(
                        format!("failed serializing capability result: {err}"),
                        None,
                    )
                })
            });
        }

        if method == "host.lease" {
            if let Some(handler) = self.lease_handler.clone() {
                return handler(params);
            }
            return Box::pin(async { Err(RpcError::method_not_found("host.lease")) });
        }

        if method == "host.yield" {
            if let Some(handler) = self.yield_handler.clone() {
                return handler(params);
            }
            return Box::pin(async { Err(RpcError::method_not_found("host.yield")) });
        }

        if let Some(custom) = self.custom_handlers.get(method).cloned() {
            return custom(params);
        }

        if let Some(action) = method.strip_prefix("host.browser.")
            && !action.is_empty()
            && let Some(browser) = self.browser_handler.clone()
        {
            return browser(action.to_owned(), params);
        }

        let missing = method.to_owned();
        Box::pin(async move { Err(RpcError::method_not_found(&missing)) })
    }
}

/// Strongly typed workspace host lease/yield notification decoded from `lease.changed`
/// or `host.lease` / `host.yield` notifications.
#[derive(Debug, Clone, PartialEq)]
pub struct HostLeaseEvent {
    pub kind: String,
    pub workspace_id: Option<String>,
    pub payload: Value,
}

impl HostLeaseEvent {
    pub fn from_notification(method: &str, params: &Value) -> Option<Self> {
        if !matches!(
            method,
            peer_contract::registry::LEASE_CHANGED | "host.lease" | "host.yield"
        ) {
            return None;
        }
        let kind = params
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or(method)
            .to_owned();
        let workspace_id = params
            .get("bot")
            .or_else(|| params.get("workspaceId"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        Some(Self {
            kind,
            workspace_id,
            payload: params.clone(),
        })
    }
}

/// Strongly typed OAuth prompt pushed by Core (`llm.oauth.prompt`, `mcp.oauth.prompt`,
/// or `oauth.prompt`) per ADR 165 §3.1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthPromptEvent {
    pub domain: String,
    pub session_id: String,
    pub flow: String,
    pub authorization_url: String,
    pub user_code: Option<String>,
    pub expires_at: Option<String>,
    pub provider_id: Option<String>,
    pub server_id: Option<String>,
    pub auth_method: Option<String>,
    pub state: Option<String>,
}

impl OAuthPromptEvent {
    /// Attempts to decode an OAuth prompt notification emitted by Peer Core.
    pub fn from_notification(method: &str, params: &Value) -> Option<Self> {
        let domain = match method {
            peer_contract::registry::LLM_OAUTH_PROMPT => "llm",
            peer_contract::registry::MCP_OAUTH_PROMPT => "mcp",
            "oauth.prompt" => "oauth",
            _ => return None,
        };
        let obj = params.as_object()?;
        let session_id = obj
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())?
            .to_owned();
        let authorization_url = obj
            .get("authorizationUrl")
            .or_else(|| obj.get("authorizeUrl"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())?
            .to_owned();
        let flow = obj
            .get("flow")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("pkce")
            .to_owned();
        let opt_str = |key: &str| {
            obj.get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        Some(Self {
            domain: domain.to_owned(),
            session_id,
            flow,
            authorization_url,
            user_code: opt_str("userCode"),
            expires_at: opt_str("expiresAt"),
            provider_id: opt_str("providerId"),
            server_id: opt_str("serverId"),
            auth_method: opt_str("authMethod"),
            state: opt_str("state"),
        })
    }
}

/// Strongly typed OS desktop notification payload pushed by Core via
/// `host.notification.show`.
#[derive(Debug, Clone, PartialEq)]
pub struct HostNotificationEvent {
    pub id: String,
    pub title: String,
    pub body: String,
    pub route_payload: Option<Value>,
}

impl HostNotificationEvent {
    /// Attempts to decode a `host.notification.show` notification emitted by Peer Core.
    pub fn from_notification(method: &str, params: &Value) -> Option<Self> {
        if method != peer_contract::registry::HOST_NOTIFICATION_SHOW {
            return None;
        }
        let obj = params.as_object()?;
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())?
            .to_owned();
        let title = obj.get("title").and_then(Value::as_str)?.to_owned();
        let body = obj
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let route_payload = obj.get("routePayload").cloned();
        Some(Self {
            id,
            title,
            body,
            route_payload,
        })
    }
}

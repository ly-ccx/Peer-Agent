//! Minimal asynchronous reverse host request handler (`host.*`) and typed
//! event parsers for [`super::LocalCoreEvent`].
//!
//! Aligns with ADR 165 §3.1–§3.2: the outer shell only needs to serve
//! `host.ping`, optional `host.openExternal`, and optional capability-negotiated
//! `host.browser.*` callbacks, plus handle Core-pushed `*.oauth.prompt` and
//! `host.notification.show` notifications.

use crate::protocol::RpcError;
use serde_json::{Value, json};
use std::{collections::HashMap, future::Future, pin::Pin, sync::Arc};

/// Boxed future returned by [`ReverseHostHandler::handle`].
pub type ReverseHostFuture = Pin<Box<dyn Future<Output = Result<Value, RpcError>> + Send>>;

/// Asynchronous callback invoked for `host.openExternal`.
pub type OpenExternalCallback =
    Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = Result<(), RpcError>> + Send>> + Send + Sync>;

/// Asynchronous callback for a custom reverse `host.*` method (such as `host.browser.*`).
pub type CustomHostMethodCallback = Arc<dyn Fn(Value) -> ReverseHostFuture + Send + Sync>;

/// Asynchronous reverse-RPC handler invoked when Peer Core sends a request
/// (such as `host.ping`, `host.openExternal`, or `host.browser.*`) back to the host shell.
///
/// The client reader loop dispatches calls onto separate Tokio tasks so handler
/// execution never blocks inbound responses or causes bidirectional deadlocks.
pub trait ReverseHostHandler: Send + Sync + 'static {
    fn handle(&self, method: &str, params: Value) -> ReverseHostFuture;
}

/// Default reverse host handler supporting `host.ping`, optional
/// `host.openExternal`, and optional custom `host.*` registrations (e.g. `host.browser.*`).
///
/// Unregistered reverse methods return JSON-RPC `-32601 Method not found`.
#[derive(Clone)]
pub struct DefaultReverseHostHandler {
    surface: String,
    open_external: Option<OpenExternalCallback>,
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

        if let Some(custom) = self.custom_handlers.get(method).cloned() {
            return custom(params);
        }

        let missing = method.to_owned();
        Box::pin(async move { Err(RpcError::method_not_found(&missing)) })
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
            "llm.oauth.prompt" => "llm",
            "mcp.oauth.prompt" => "mcp",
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
        if method != "host.notification.show" {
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

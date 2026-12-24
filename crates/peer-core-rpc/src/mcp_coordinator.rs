//! Per-CoreEngine coordinator for shell-agnostic MCP OAuth2 PKCE sessions
//! (`classic.mcp.oauth_start`, `classic.mcp.oauth_finish`, `classic.mcp.oauth_cancel`).

use crate::{protocol::RpcError, server::PeerHub};
use peer_contract::events::{McpCompletion, OAuthEvent};
use peer_runtime::{
    CancellationToken, mcp_manage,
    mcp_oauth::{self, DeferredManualOAuth},
    model_config::connectivity::sanitize_diagnostic_detail,
};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{Notify, oneshot};
use uuid::Uuid;
use zeroize::Zeroizing;

const OAUTH_CANCEL_WAIT: Duration = Duration::from_millis(600);

type ManualReplySlot = Arc<Mutex<Option<oneshot::Sender<Result<Value, RpcError>>>>>;

struct ActiveMcpOAuth {
    session_id: String,
    server_id: String,
    cancel: CancellationToken,
    manual_tx: Option<oneshot::Sender<Zeroizing<String>>>,
    manual_reply: ManualReplySlot,
    done: Arc<Notify>,
}

struct DeferredEntry {
    server_id: String,
    session_id: String,
    deferred: DeferredManualOAuth,
}

pub struct McpCoordinator {
    active_oauth: Arc<Mutex<Option<ActiveMcpOAuth>>>,
    deferred_manual: Arc<Mutex<Option<DeferredEntry>>>,
}

impl Default for McpCoordinator {
    fn default() -> Self {
        Self::new()
    }
}

impl McpCoordinator {
    pub fn new() -> Self {
        Self {
            active_oauth: Arc::new(Mutex::new(None)),
            deferred_manual: Arc::new(Mutex::new(None)),
        }
    }

    pub fn shutdown(&self) {
        if let Ok(mut guard) = self.active_oauth.lock()
            && let Some(active) = guard.take()
        {
            active.cancel.cancel();
        }
        if let Ok(mut guard) = self.deferred_manual.lock() {
            *guard = None;
        }
    }

    pub async fn cancel_oauth(&self, session_id: Option<&str>, server_id: Option<&str>) -> Value {
        let taken = {
            let Ok(mut guard) = self.active_oauth.lock() else {
                return json!({ "success": true });
            };
            let matches = guard.as_ref().is_some_and(|active| {
                session_id.is_none_or(|target| active.session_id == target)
                    && server_id.is_none_or(|target| active.server_id == target)
            });
            if matches { guard.take() } else { None }
        };
        if let Ok(mut guard) = self.deferred_manual.lock()
            && guard.as_ref().is_some_and(|d| {
                session_id.is_none_or(|target| d.session_id == target)
                    && server_id.is_none_or(|target| d.server_id == target)
            })
        {
            *guard = None;
        }
        if let Some(active) = taken {
            active.cancel.cancel();
            let _ = tokio::time::timeout(OAUTH_CANCEL_WAIT, active.done.notified()).await;
        }
        json!({ "success": true })
    }

    pub async fn start_oauth(
        &self,
        home: PathBuf,
        hub: Arc<PeerHub>,
        shutdown: CancellationToken,
        server_id: String,
    ) -> Result<Value, RpcError> {
        let trimmed = server_id.trim().to_owned();
        if trimmed.is_empty() {
            return Err(RpcError::invalid_params("serverId or mcpId is required"));
        }

        // Cancel any previous active MCP OAuth session and wait for loopback port release.
        let _ = self.cancel_oauth(None, None).await;

        let cancel = shutdown.child_token();
        let interactive = mcp_oauth::prepare_interactive(&home, &trimmed, &cancel)
            .await
            .map_err(map_oauth_error)?;

        let session_id = Uuid::new_v4().to_string();
        let authorization_url = interactive.authorization_url().to_owned();
        let state = interactive.state().to_owned();
        let done = Arc::new(Notify::new());
        let (manual_tx, manual_rx) = oneshot::channel::<Zeroizing<String>>();
        let manual_reply: ManualReplySlot = Arc::new(Mutex::new(None));

        {
            let mut guard = self
                .active_oauth
                .lock()
                .map_err(|_| RpcError::internal_error("mcp_oauth_state_lock_poisoned"))?;
            *guard = Some(ActiveMcpOAuth {
                session_id: session_id.clone(),
                server_id: trimmed.clone(),
                cancel: cancel.clone(),
                manual_tx: Some(manual_tx),
                manual_reply: Arc::clone(&manual_reply),
                done: Arc::clone(&done),
            });
        }

        let prompt = OAuthEvent {
            session_id: session_id.clone(),
            server_id: Some(trimmed.clone()),
            flow: Some("pkce".into()),
            authorization_url: Some(authorization_url.clone()),
            state: Some(state.clone()),
            ..Default::default()
        };
        let _ = hub
            .emit::<peer_contract::registry::McpOauthPrompt>(prompt)
            .await;
        let active_slot = Arc::clone(&self.active_oauth);
        let deferred_slot = Arc::clone(&self.deferred_manual);
        let task_session_id = session_id.clone();
        let task_server_id = trimmed.clone();
        let task_hub = Arc::clone(&hub);
        let task_done = Arc::clone(&done);
        let task_reply = Arc::clone(&manual_reply);

        tokio::spawn(async move {
            let outcome =
                mcp_oauth::complete_interactive(interactive, &home, manual_rx, &cancel).await;

            // Clear active slot and wake cancel/replacement waiters BEFORE broadcasting.
            if let Ok(mut guard) = active_slot.lock()
                && guard
                    .as_ref()
                    .is_some_and(|a| a.session_id == task_session_id)
            {
                *guard = None;
            }
            task_done.notify_waiters();

            match outcome {
                Ok(()) => {
                    let probe = mcp_manage::refresh_manifest(&home, &task_server_id, &cancel)
                        .await
                        .unwrap_or_else(|_| json!({ "ok": true, "success": true }));
                    emit_completion(&task_hub, task_session_id, task_server_id, probe).await;
                    if let Ok(mut slot) = task_reply.lock()
                        && let Some(tx) = slot.take()
                    {
                        let _ = tx.send(Ok(json!({ "ok": true })));
                    }
                }
                Err((maybe_deferred, code)) => {
                    if let Some(deferred) = maybe_deferred
                        && let Ok(mut slot) = deferred_slot.lock()
                    {
                        *slot = Some(DeferredEntry {
                            server_id: task_server_id.clone(),
                            session_id: task_session_id.clone(),
                            deferred: *deferred,
                        });
                    }
                    let safe_message = sanitize_oauth_error(code);
                    let failed = OAuthEvent {
                        session_id: task_session_id,
                        server_id: Some(task_server_id),
                        code: Some(code.into()),
                        message: Some(safe_message),
                        ..Default::default()
                    };
                    let _ = task_hub
                        .emit::<peer_contract::registry::McpOauthFailed>(failed)
                        .await;
                    if let Ok(mut slot) = task_reply.lock()
                        && let Some(tx) = slot.take()
                    {
                        let _ = tx.send(Err(map_oauth_error(code)));
                    }
                }
            }
        });

        Ok(json!({
            "sessionId": session_id,
            "serverId": trimmed,
            "flow": "pkce",
            "authorizationUrl": authorization_url,
            "state": state,
            "status": "redirect",
            "redirected": true,
        }))
    }

    pub async fn finish_oauth(
        &self,
        home: PathBuf,
        hub: Arc<PeerHub>,
        shutdown: CancellationToken,
        server_id: String,
        authorization_code: Zeroizing<String>,
    ) -> Result<Value, RpcError> {
        let trimmed_server = server_id.trim().to_owned();
        if trimmed_server.is_empty() {
            return Err(RpcError::invalid_params("serverId or mcpId is required"));
        }
        if authorization_code.trim().is_empty() {
            return Err(RpcError::invalid_params(
                "MCP OAuth authorization code is required.",
            ));
        }

        // Path 1: deliver into the currently running interactive OAuth session.
        let active_delivery = {
            let mut guard = self
                .active_oauth
                .lock()
                .map_err(|_| RpcError::internal_error("mcp_oauth_state_lock_poisoned"))?;
            if let Some(active) = guard.as_mut()
                && active.server_id == trimmed_server
                && let Some(tx) = active.manual_tx.take()
            {
                let (reply_tx, reply_rx) = oneshot::channel();
                if let Ok(mut slot) = active.manual_reply.lock() {
                    *slot = Some(reply_tx);
                }
                Some((tx, reply_rx))
            } else {
                None
            }
        };

        if let Some((tx, reply_rx)) = active_delivery {
            if tx.send(authorization_code).is_ok() {
                return reply_rx
                    .await
                    .map_err(|_| RpcError::internal_error("mcp_oauth_session_closed"))?;
            }
            return Err(RpcError::internal_error("mcp_oauth_session_closed"));
        }

        // Path 2: complete a deferred session retained after a loopback callback timeout.
        let deferred_entry = {
            let mut guard = self
                .deferred_manual
                .lock()
                .map_err(|_| RpcError::internal_error("mcp_oauth_state_lock_poisoned"))?;
            if guard
                .as_ref()
                .is_some_and(|d| d.server_id == trimmed_server)
            {
                guard.take()
            } else {
                None
            }
        };

        let Some(entry) = deferred_entry else {
            return Err(RpcError::invalid_params("mcp_oauth_session_not_found"));
        };

        let cancel = shutdown.child_token();
        entry
            .deferred
            .complete(&home, authorization_code, &cancel)
            .await
            .map_err(map_oauth_error)?;

        let probe = mcp_manage::refresh_manifest(&home, &trimmed_server, &cancel)
            .await
            .unwrap_or_else(|_| json!({ "ok": true, "success": true }));
        emit_completion(&hub, entry.session_id, trimmed_server.to_owned(), probe).await;
        Ok(json!({ "ok": true }))
    }
}

fn sanitize_oauth_error(code: &str) -> String {
    if code == "mcp_oauth_timeout" {
        return "MCP OAuth callback timed out".to_owned();
    }
    let cleaned = sanitize_diagnostic_detail(code);
    if cleaned.trim().is_empty() {
        "mcp_oauth_failed".to_owned()
    } else {
        cleaned
    }
}

fn map_oauth_error(code: &str) -> RpcError {
    let safe = sanitize_oauth_error(code);
    match code {
        "mcp_server_not_found"
        | "MCP_OAUTH_UNSUPPORTED_TRANSPORT"
        | "MCP_OAUTH_NOT_CONFIGURED"
        | "mcp_oauth_code_required"
        | "mcp_oauth_session_not_found" => RpcError::invalid_params(safe),
        _ => RpcError::internal_error(safe),
    }
}

async fn emit_completion(hub: &PeerHub, session_id: String, server_id: String, probe: Value) {
    if let Some(p) = crate::server::event_record::<peer_contract::responses::McpConnection>(probe) {
        let event = McpCompletion {
            session_id,
            server_id,
            oauth: "connected".into(),
            ok: p.ok,
            success: p.success,
            state: p.state,
            tool_count: p.tool_count,
            tools_count: p.tools_count,
            resources_count: p.resources_count,
            prompts_count: p.prompts_count,
            manifest: p.manifest,
            view: p.view,
            health: p.health,
            auth: p.auth,
            message: p.message,
            errors: p.errors,
        };
        let _ = hub
            .emit::<peer_contract::registry::McpOauthCompleted>(event)
            .await;
    }
}

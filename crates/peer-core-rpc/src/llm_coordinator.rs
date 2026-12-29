//! Per-CoreEngine coordinator for background LLM maintenance (single-flight OAuth
//! silent refresh and `models.dev` pricing backfill) and interactive OAuth sessions
//! (ChatGPT PKCE + Grok Device Flow).
use crate::{protocol::RpcError, server::PeerHub};
use peer_contract::events::{OAuthEvent, TimeStamp};
use peer_runtime::{
    CancellationToken, model_auth,
    model_config::{catalog_data, connectivity, crud, models_catalog},
};
use serde_json::{Map, Value, json};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::oneshot;
use uuid::Uuid;

const OAUTH_REFRESH_LEAD_MS: u64 = 60_000;
const OAUTH_FAILURE_COOLDOWN: Duration = Duration::from_secs(60);
const OAUTH_PENDING_COOLDOWN: Duration = Duration::from_secs(300);
const OAUTH_CANCEL_WAIT: Duration = Duration::from_millis(600);

struct ResetFlagGuard {
    flag: Arc<AtomicBool>,
}

impl Drop for ResetFlagGuard {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::SeqCst);
    }
}

struct ActiveOAuthSession {
    owner: u64,
    session_id: String,
    cancel: CancellationToken,
    prompt: Option<OAuthEvent>,
    done: Option<oneshot::Receiver<bool>>,
}

pub struct LlmCoordinator {
    #[cfg(test)]
    attempts: std::sync::atomic::AtomicUsize,
    refresh_in_flight: Arc<AtomicBool>,
    backfill_in_flight: Arc<AtomicBool>,
    refresh_cooldowns: Arc<Mutex<HashMap<String, (Instant, String)>>>,
    active_oauth: Arc<Mutex<Option<ActiveOAuthSession>>>,
}

impl Default for LlmCoordinator {
    fn default() -> Self {
        Self::new()
    }
}

impl LlmCoordinator {
    #[cfg(test)]
    pub(crate) fn maintenance_attempts(&self) -> usize {
        self.attempts.load(Ordering::SeqCst)
    }
    pub fn new() -> Self {
        Self {
            #[cfg(test)]
            attempts: Default::default(),
            refresh_in_flight: Arc::new(AtomicBool::new(false)),
            backfill_in_flight: Arc::new(AtomicBool::new(false)),
            refresh_cooldowns: Arc::new(Mutex::new(HashMap::new())),
            active_oauth: Arc::new(Mutex::new(None)),
        }
    }

    pub fn shutdown(&self) {
        if let Ok(mut guard) = self.active_oauth.lock()
            && let Some(active) = guard.take()
        {
            active.cancel.cancel();
        }
    }

    /// Non-blocking single-flight background OAuth silent refresh for expired channels.
    /// Explicit maintenance only, never scheduled by compatibility reads. Applies
    /// per-channel cooldown backoff on failure to prevent lock/network storms.
    pub fn schedule_oauth_refresh(
        &self,
        home: PathBuf,
        hub: Arc<PeerHub>,
        shutdown: CancellationToken,
    ) {
        #[cfg(test)]
        self.attempts.fetch_add(1, Ordering::SeqCst);
        if shutdown.is_cancelled() || peer_runtime::model_config::require_direct_writer().is_err() {
            return;
        }
        if self
            .refresh_in_flight
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let flag = Arc::clone(&self.refresh_in_flight);
        let cooldowns = Arc::clone(&self.refresh_cooldowns);
        tokio::spawn(async move {
            let _guard = ResetFlagGuard { flag };
            let Ok(raw_candidates) =
                crud::list_expired_oauth_candidates(&home, OAUTH_REFRESH_LEAD_MS)
            else {
                return;
            };
            let candidates: Vec<(String, String, String)> = raw_candidates
                .into_iter()
                .filter(|(group_id, _, fingerprint)| {
                    !cooldowns.lock().ok().is_some_and(|map| {
                        map.get(group_id).is_some_and(|(until, prev_fp)| {
                            prev_fp == fingerprint && *until > Instant::now()
                        })
                    })
                })
                .collect();

            let mut refreshed_ids = Vec::new();
            for (group_id, auth_method, fingerprint) in candidates {
                if shutdown.is_cancelled()
                    || peer_runtime::model_config::require_direct_writer().is_err()
                {
                    break;
                }
                match model_auth::refresh_channel_oauth(&home, &group_id, &auth_method, &shutdown)
                    .await
                {
                    Ok(true) => {
                        if let Ok(mut map) = cooldowns.lock() {
                            map.remove(&group_id);
                        }
                        refreshed_ids.push(group_id);
                    }
                    Ok(false) => {}
                    Err(err) => {
                        let backoff = if err.code == "model_oauth_refresh_pending" {
                            OAUTH_PENDING_COOLDOWN
                        } else {
                            OAUTH_FAILURE_COOLDOWN
                        };
                        if let Ok(mut map) = cooldowns.lock() {
                            map.insert(group_id, (Instant::now() + backoff, fingerprint));
                        }
                    }
                }
            }

            if !refreshed_ids.is_empty() {
                let count = refreshed_ids.len();
                for provider_id in &refreshed_ids {
                    let _ = hub
                        .emit::<peer_contract::registry::LlmOauthRefreshed>(
                            peer_contract::events::Refreshed {
                                provider_id: provider_id.to_string(),
                                refreshed: count,
                            },
                        )
                        .await;
                }
                let _ = hub
                    .emit::<peer_contract::registry::LlmProvidersChanged>(
                        peer_contract::events::ProvidersChanged {
                            reason: "oauth_refreshed".into(),
                            id: None,
                            provider_id: None,
                            updated: None,
                            refreshed: Some(count),
                        },
                    )
                    .await;
            }
        });
    }

    /// Non-blocking single-flight background pricing/capability backfill from `models.dev`.
    /// Never blocks read paths and only acquires the write lock when missing fields can be filled.
    pub fn schedule_pricing_backfill(
        &self,
        home: PathBuf,
        hub: Arc<PeerHub>,
        shutdown: CancellationToken,
    ) {
        #[cfg(test)]
        self.attempts.fetch_add(1, Ordering::SeqCst);
        if shutdown.is_cancelled() || peer_runtime::model_config::require_direct_writer().is_err() {
            return;
        }
        if self
            .backfill_in_flight
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let flag = Arc::clone(&self.backfill_in_flight);
        tokio::spawn(async move {
            let _guard = ResetFlagGuard { flag };
            if let Ok(result) = models_catalog::backfill_missing_pricing(&home, &shutdown).await
                && result.get("updated").and_then(Value::as_u64).unwrap_or(0) > 0
            {
                let _ = hub
                    .emit::<peer_contract::registry::LlmProvidersChanged>(
                        peer_contract::events::ProvidersChanged {
                            reason: "pricing_backfill".into(),
                            id: None,
                            provider_id: None,
                            updated: result["updated"].as_u64(),
                            refreshed: None,
                        },
                    )
                    .await;
            }
        });
    }

    #[cfg(test)]
    pub fn pending_oauth(&self) -> Value {
        self.pending_for(0)
    }
    pub(crate) fn pending_for(&self, owner: u64) -> Value {
        self.active_oauth
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().filter(|s| s.owner == owner && !s.cancel.is_cancelled()).and_then(|s| s.prompt.clone()))
            .map(|p| json!(p))
            .unwrap_or(Value::Null)
    }

    pub(crate) fn disconnected(&self, owner: u64) {
        if let Ok(mut slot) = self.active_oauth.lock()
            && slot.as_ref().is_some_and(|s| s.owner == owner)
            && let Some(s) = slot.take()
        {
            s.cancel.cancel();
        }
    }
    pub async fn cancel_oauth(&self, owner: u64, session_id: Option<&str>) -> Value {
        let waiting = self.active_oauth.lock().ok().and_then(|mut slot| {
            let active = slot.as_mut().filter(|s| {
                s.owner == owner && session_id == Some(s.session_id.as_str())
            })?;
            active.cancel.cancel();
            active.prompt = None;
            active.done.take()
        });
        // A lost or late cancel must not be reported as an acknowledgement
        // of cancellation after the credential transaction already committed.
        let stopped = match waiting {
            Some(done) => matches!(tokio::time::timeout(OAUTH_CANCEL_WAIT, done).await, Ok(Ok(true))),
            None => false,
        };
        json!({ "success": stopped })
    }

    pub async fn start_oauth(
        &self,
        ctx: &crate::server::ServerContext,
        params: Value,
    ) -> Result<Value, RpcError> {
        #[cfg(not(all(feature = "local-daily", target_os = "macos", not(feature = "local-acceptance"))))]
        peer_runtime::model_config::require_direct_writer()
            .map_err(|e| RpcError::invalid_request(e.code))?;
        #[cfg(all(feature = "local-daily", target_os = "macos", not(feature = "local-acceptance")))]
        let (group, expected, scope, client) = {
            let denied = || RpcError::invalid_request("MODEL_TARGET_CHANGED");
            let p: peer_contract::params::ClassicLlmOauthStartParams =
                serde_json::from_value(params.clone()).map_err(|_| denied())?;
            if p.id.trim().is_empty() || p.id != p.id.trim() {
                return Err(denied());
            }
            (p.group_id.ok_or_else(denied)?, p.expected.ok_or_else(denied)?, ctx.edit_scope, ctx.model_client().ok_or_else(denied)?)
        };
        let owner = ctx.client_id();
        let home = ctx.config.data_home.clone();
        let caller = ctx.peer.clone();
        let shutdown = ctx.shutdown_token();
        let obj = params.as_object();
        let existing_id = obj
            .and_then(|o| o.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let mut draft = obj
            .and_then(|o| o.get("draft"))
            .filter(|v| v.is_object())
            .cloned();
        let explicit_auth = obj
            .and_then(|o| o.get("authMethod"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let explicit_channel = obj
            .and_then(|o| o.get("channelId"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        if existing_id.is_none()
            && draft.is_none()
            && (explicit_channel.is_some() || explicit_auth.is_some())
        {
            let mut m = Map::new();
            if let Some(ch) = explicit_channel {
                m.insert("channelId".into(), json!(ch));
            }
            if let Some(am) = explicit_auth.as_deref() {
                m.insert("authMethod".into(), json!(am));
            }
            draft = Some(Value::Object(m));
        }

        if existing_id.is_none() && draft.is_none() {
            return Err(RpcError::invalid_params("provider id or draft required"));
        }

        let existing_view = if let Some(ref id) = existing_id {
            crud::list_providers(&home)
                .ok()
                .and_then(|list| list.into_iter().find(|p| p["id"].as_str() == Some(id)))
        } else {
            None
        };

        let auth_method = explicit_auth
            .or_else(|| {
                draft
                    .as_ref()
                    .and_then(|d| d.get("authMethod"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .or_else(|| {
                existing_view
                    .as_ref()
                    .and_then(|p| p.get("authMethod"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "oauth_chatgpt".to_owned());

        if draft.is_none() && existing_view.is_none() {
            return Err(RpcError::invalid_params(format!(
                "unsupported_oauth_method:{auth_method}"
            )));
        }
        if let Some(ref d) = draft
            && catalog_data::retired_model_config_code(d).is_some()
        {
            return Err(RpcError::invalid_params(format!(
                "unsupported_oauth_method:{auth_method}"
            )));
        }
        let flow = model_auth::subscription::flow(&auth_method).ok_or_else(|| {
            RpcError::invalid_params(format!("unsupported_oauth_method:{auth_method}"))
        })?;

        #[cfg(all(feature = "local-daily", target_os = "macos", not(feature = "local-acceptance")))]
        if existing_id.is_none() || draft.is_some()
            || existing_view.as_ref().is_none_or(|p| p["groupId"] != group || p["authMethod"] != auth_method)
        {
            return Err(RpcError::invalid_request("MODEL_TARGET_CHANGED"));
        }

        let session_id = Uuid::new_v4().to_string();
        let cancel = shutdown.child_token();
        let (task_done, done) = oneshot::channel();

        {
            let mut guard = self
                .active_oauth
                .lock()
                .map_err(|_| RpcError::internal_error("oauth_state_lock_poisoned"))?;
            if guard.is_some() {
                return Err(RpcError::invalid_request("OAUTH_IN_PROGRESS"));
            }
            *guard = Some(ActiveOAuthSession {
                owner,
                session_id: session_id.clone(),
                cancel: cancel.clone(),
                prompt: None,
                done: Some(done),
            });
        }

        let (prompt_tx, prompt_rx) = oneshot::channel::<Result<OAuthEvent, String>>();
        let active_slot = Arc::clone(&self.active_oauth);
        let task_session_id = session_id.clone();
        let task_provider_id = existing_id.clone();
        let task_auth = auth_method.clone();
        let task_caller = caller.clone();
        let prompt_tx_cell = Arc::new(Mutex::new(Some(prompt_tx)));
        let prompt_tx_for_present = Arc::clone(&prompt_tx_cell);

        tokio::spawn(async move {
            let present_slot = Arc::clone(&active_slot);
            let present_session = task_session_id.clone();
            let present_provider = task_provider_id.clone();
            let present_auth = task_auth.clone();

            let present = move |prompt: &peer_protocol::ModelAuthorizationPrompt| {
                    let val = OAuthEvent {
                        session_id: present_session.clone(),
                        provider_id: present_provider.clone(),
                        auth_method: Some(present_auth.clone()),
                        flow: Some(flow.into()),
                        authorization_url: Some(prompt.authorization_url.clone()),
                        user_code: prompt.user_code.clone(),
                        expires_at: prompt.expires_at.clone().map(TimeStamp::Iso),
                        ..Default::default()
                    };
                    if let Ok(mut guard) = present_slot.lock()
                        && let Some(active) = guard.as_mut()
                        && active.session_id == present_session
                    {
                        active.prompt = Some(val.clone());
                    }
                    if let Ok(mut tx_guard) = prompt_tx_for_present.lock()
                        && let Some(tx) = tx_guard.take()
                    {
                        tx.send(Ok(val)).map_err(|_| peer_runtime::model::ModelError::new("CANCELLED"))?;
                    }
                    Ok(())
                };
            #[cfg(not(all(feature = "local-daily", target_os = "macos", not(feature = "local-acceptance"))))]
            let outcome = {
                // The ordinary route remains gated by require_direct_writer.
                model_auth::run_interactive_oauth(&home, task_provider_id.as_deref(),
                    draft.as_ref(), &task_auth, &cancel, present, || {}).await
            };
            #[cfg(all(feature = "local-daily", target_os = "macos", not(feature = "local-acceptance")))]
            let outcome = {
                let check = || {
                    !cancel.is_cancelled()
                        && client.current()
                        && active_slot.lock().is_ok_and(|s| s.as_ref().is_some_and(|a|
                            a.owner == owner && a.session_id == task_session_id))
                };
                model_auth::reauthorize_subscription(
                    &home, task_provider_id.as_deref().unwrap_or_default(), &task_auth,
                    crud::EditCondition { scope, group_id: &group, expected: &expected },
                    &cancel, check, present,
                ).await.map(|()| {
                    // This branch only runs after Helper CAS and exact readback.
                    // Do not echo the old directory's cached expiry in the event.
                    let mut provider = existing_view.unwrap_or_default();
                    provider["oauthStatus"] = json!({"status": "connected"});
                    provider["apiKeyConfigured"] = json!(true);
                    model_auth::InteractiveOAuthResult { provider, models: None }
                }).map_err(|e| e.code.to_owned())
            };

            // Clear active slot and wake any cancel/replacement waiter BEFORE notifying clients.
            if let Ok(mut guard) = active_slot.lock()
                && guard
                    .as_ref()
                    .is_some_and(|a| a.session_id == task_session_id)
            {
                *guard = None;
            }
            let _ = task_done.send(matches!(&outcome, Err(code) if code == "CANCELLED"));

            match outcome {
                Ok(result) => {
                    let provider_id = result
                        .provider
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let authorized = OAuthEvent {
                        session_id: task_session_id.clone(),
                        provider_id: Some(provider_id.clone()),
                        auth_method: Some(task_auth),
                        ..Default::default()
                    };
                    let _ = task_caller
                        .emit_caller::<peer_contract::registry::LlmOauthAuthorized>(authorized)
                        .await;
                    if let Some(provider) = crate::server::event_record(result.provider) {
                        let event = OAuthEvent {
                            session_id: task_session_id,
                            provider_id: Some(provider_id.clone()),
                            provider: Some(provider),
                            models: result
                                .models
                                .and_then(|m| crate::server::event_record(Value::Array(m))),
                            ..Default::default()
                        };
                        let _ = task_caller
                            .emit_caller::<peer_contract::registry::LlmOauthCompleted>(event)
                            .await;
                    }
                    let _ = task_caller
                        .emit_caller::<peer_contract::registry::LlmProvidersChanged>(
                            peer_contract::events::ProvidersChanged {
                                reason: "oauth_completed".into(),
                                id: None,
                                provider_id: Some(provider_id.to_string()),
                                updated: None,
                                refreshed: None,
                            },
                        )
                        .await;
                }
                Err(err) => {
                    let safe_message = sanitize_oauth_error(&err);
                    let code = oauth_error_code(&safe_message);
                    if let Ok(mut tx_guard) = prompt_tx_cell.lock()
                        && let Some(tx) = tx_guard.take()
                    {
                        let _ = tx.send(Err(safe_message.clone()));
                    }
                    let event = OAuthEvent {
                        session_id: task_session_id,
                        provider_id: task_provider_id,
                        code: Some(code),
                        message: Some(safe_message),
                        ..Default::default()
                    };
                    let _ = task_caller
                        .emit_caller::<peer_contract::registry::LlmOauthFailed>(event)
                        .await;
                }
            }
        });

        match prompt_rx.await {
            Ok(Ok(prompt_payload)) => {
                let response = json!(prompt_payload);
                if caller.emit_caller::<peer_contract::registry::LlmOauthPrompt>(prompt_payload)
                    .await.is_err() {
                    self.cancel_oauth(owner, Some(&session_id)).await;
                    return Err(RpcError::internal_error("OAUTH_CONNECTION_LOST"));
                }
                Ok(response)
            }
            Ok(Err(err)) => Err(RpcError::internal_error(err)),
            Err(_) => Err(RpcError::internal_error("oauth_login_failed")),
        }
    }
}

fn sanitize_oauth_error(err: &str) -> String {
    let cleaned = connectivity::sanitize_diagnostic_detail(err);
    if cleaned.trim().is_empty() {
        "oauth_login_failed".to_owned()
    } else {
        cleaned
    }
}

fn oauth_error_code(message: &str) -> String {
    let first = message.split(':').next().unwrap_or(message).trim();
    if !first.is_empty()
        && first.len() <= 80
        && first
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    {
        first.to_owned()
    } else {
        "oauth_login_failed".to_owned()
    }
}

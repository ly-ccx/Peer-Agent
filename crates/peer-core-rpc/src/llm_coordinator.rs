//! Per-CoreEngine coordinator for background LLM maintenance (single-flight OAuth
//! silent refresh and `models.dev` pricing backfill) and interactive OAuth sessions
//! (ChatGPT PKCE + Grok Device Flow).
use crate::{protocol::RpcError, server::PeerHub};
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
use tokio::sync::{Notify, oneshot};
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
    session_id: String,
    cancel: CancellationToken,
    prompt: Option<Value>,
    done: Arc<Notify>,
}

pub struct LlmCoordinator {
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
    pub fn new() -> Self {
        Self {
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
    /// Never blocks read paths (`providers.list` / `providers.groups`) and applies
    /// per-channel cooldown backoff on failure to prevent lock/network storms.
    pub fn schedule_oauth_refresh(
        &self,
        home: PathBuf,
        hub: Arc<PeerHub>,
        shutdown: CancellationToken,
    ) {
        if shutdown.is_cancelled() {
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
                if shutdown.is_cancelled() {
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
                        .broadcast_notification(
                            "llm.oauth.refreshed",
                            json!({
                                "providerId": provider_id,
                                "refreshed": count,
                            }),
                        )
                        .await;
                }
                let _ = hub
                    .broadcast_notification(
                        "llm.providers.changed",
                        json!({
                            "reason": "oauth_refreshed",
                            "refreshed": count,
                        }),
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
        if shutdown.is_cancelled() {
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
                    .broadcast_notification(
                        "llm.providers.changed",
                        json!({
                            "reason": "pricing_backfill",
                            "updated": result["updated"],
                        }),
                    )
                    .await;
            }
        });
    }

    pub fn pending_oauth(&self) -> Value {
        self.active_oauth
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().and_then(|s| s.prompt.clone()))
            .unwrap_or(Value::Null)
    }

    pub async fn cancel_oauth(&self, session_id: Option<&str>) -> Value {
        let taken = {
            let Ok(mut guard) = self.active_oauth.lock() else {
                return json!({ "success": true });
            };
            let should_cancel = guard
                .as_ref()
                .is_some_and(|active| session_id.is_none_or(|target| active.session_id == target));
            if should_cancel { guard.take() } else { None }
        };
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
        params: Value,
    ) -> Result<Value, RpcError> {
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
        if !matches!(auth_method.as_str(), "oauth_chatgpt" | "oauth_grok") {
            return Err(RpcError::invalid_params(format!(
                "unsupported_oauth_method:{auth_method}"
            )));
        }

        // Cancel any previous active OAuth flow and wait for loopback port 1455 release.
        let _ = self.cancel_oauth(None).await;

        let session_id = Uuid::new_v4().to_string();
        let flow = if auth_method == "oauth_grok" {
            "device"
        } else {
            "pkce"
        };
        let cancel = shutdown.child_token();
        let done = Arc::new(Notify::new());

        {
            let mut guard = self
                .active_oauth
                .lock()
                .map_err(|_| RpcError::internal_error("oauth_state_lock_poisoned"))?;
            *guard = Some(ActiveOAuthSession {
                session_id: session_id.clone(),
                cancel: cancel.clone(),
                prompt: None,
                done: Arc::clone(&done),
            });
        }

        let (prompt_tx, prompt_rx) = oneshot::channel::<Result<Value, String>>();
        let active_slot = Arc::clone(&self.active_oauth);
        let task_session_id = session_id.clone();
        let task_provider_id = existing_id.clone();
        let task_auth = auth_method.clone();
        let task_hub = Arc::clone(&hub);
        let task_done = Arc::clone(&done);
        let prompt_tx_cell = Arc::new(Mutex::new(Some(prompt_tx)));
        let prompt_tx_for_present = Arc::clone(&prompt_tx_cell);

        tokio::spawn(async move {
            let present_slot = Arc::clone(&active_slot);
            let present_session = task_session_id.clone();
            let present_provider = task_provider_id.clone();
            let present_auth = task_auth.clone();

            let auth_hub = Arc::clone(&task_hub);
            let auth_session = task_session_id.clone();
            let auth_provider = task_provider_id.clone();
            let auth_method_cb = task_auth.clone();

            let outcome = model_auth::run_interactive_oauth(
                &home,
                task_provider_id.as_deref(),
                draft.as_ref(),
                &task_auth,
                &cancel,
                move |prompt| {
                    let mut payload = Map::new();
                    payload.insert("sessionId".into(), json!(present_session));
                    if let Some(ref pid) = present_provider {
                        payload.insert("providerId".into(), json!(pid));
                    }
                    payload.insert("authMethod".into(), json!(present_auth));
                    payload.insert("flow".into(), json!(flow));
                    payload.insert("authorizationUrl".into(), json!(prompt.authorization_url));
                    if let Some(ref code) = prompt.user_code {
                        payload.insert("userCode".into(), json!(code));
                    }
                    if let Some(ref exp) = prompt.expires_at {
                        payload.insert("expiresAt".into(), json!(exp));
                    }
                    let val = Value::Object(payload);
                    if let Ok(mut guard) = present_slot.lock()
                        && let Some(active) = guard.as_mut()
                        && active.session_id == present_session
                    {
                        active.prompt = Some(val.clone());
                    }
                    if let Ok(mut tx_guard) = prompt_tx_for_present.lock()
                        && let Some(tx) = tx_guard.take()
                    {
                        let _ = tx.send(Ok(val));
                    }
                    Ok(())
                },
                move || {
                    let hub = Arc::clone(&auth_hub);
                    let payload = json!({
                        "sessionId": auth_session,
                        "providerId": auth_provider,
                        "authMethod": auth_method_cb,
                    });
                    tokio::spawn(async move {
                        let _ = hub
                            .broadcast_notification("llm.oauth.authorized", payload)
                            .await;
                    });
                },
            )
            .await;

            // Clear active slot and wake any cancel/replacement waiter BEFORE notifying clients.
            if let Ok(mut guard) = active_slot.lock()
                && guard
                    .as_ref()
                    .is_some_and(|a| a.session_id == task_session_id)
            {
                *guard = None;
            }
            task_done.notify_waiters();

            match outcome {
                Ok(result) => {
                    let provider_id = result
                        .provider
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let mut completed = Map::new();
                    completed.insert("sessionId".into(), json!(task_session_id));
                    completed.insert("providerId".into(), json!(provider_id));
                    completed.insert("provider".into(), result.provider);
                    if let Some(models) = result.models {
                        completed.insert("models".into(), Value::Array(models));
                    }
                    let _ = task_hub
                        .broadcast_notification("llm.oauth.completed", Value::Object(completed))
                        .await;
                    let _ = task_hub
                        .broadcast_notification(
                            "llm.providers.changed",
                            json!({
                                "reason": "oauth_completed",
                                "providerId": provider_id,
                            }),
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
                    let mut failed = Map::new();
                    failed.insert("sessionId".into(), json!(task_session_id));
                    if let Some(ref pid) = task_provider_id {
                        failed.insert("providerId".into(), json!(pid));
                    }
                    failed.insert("code".into(), json!(code));
                    failed.insert("message".into(), json!(safe_message));
                    let _ = task_hub
                        .broadcast_notification("llm.oauth.failed", Value::Object(failed))
                        .await;
                }
            }
        });

        match prompt_rx.await {
            Ok(Ok(prompt_payload)) => {
                let _ = hub
                    .broadcast_notification("llm.oauth.prompt", prompt_payload.clone())
                    .await;
                Ok(prompt_payload)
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

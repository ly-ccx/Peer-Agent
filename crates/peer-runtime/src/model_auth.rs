//! Explicit account management. It cannot execute a tool or admit a task.
use crate::{
    CancellationToken,
    credentials::{CredentialError, CredentialSnapshot, HelperClient},
    model::ModelError,
    model_oauth::{now_ms, provider, token::Token, token_http},
    oauth_callback,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use peer_protocol::{ModelAccountState, ModelAccountStatus, ModelMetadataState};
use reqwest::Url;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
fn credential_error(error: CredentialError) -> ModelError {
    ModelError::new(if error == CredentialError::Cancelled {
        "CANCELLED"
    } else {
        "model_credential_unavailable"
    })
}
mod config;
mod device;
use config::LoginConfig;
struct Account {
    home: PathBuf,
    channel: Value,
    id: String,
    auth: String,
    key: String,
    helper: HelperClient,
}
impl Account {
    fn load(home: &Path, id: &str) -> Result<Self, ModelError> {
        if id.is_empty()
            || id.contains("..")
            || id.len() > 200
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
        {
            return Err(ModelError::new("model_account_id_invalid"));
        }
        let config = crate::model_config::read_binding(&home.join("llm-providers.json"))?;
        let channel = Self::channel(&config, id)?;
        if ["apiKey", "oauthTokens", "oauthClientSecret"]
            .iter()
            .any(|key| channel.get(key).is_some())
            || !channel["proxy"].is_null()
        {
            return Err(ModelError::new("native_model_channel_unsupported"));
        }
        let auth = crate::model_config::account_auth(&channel)?;
        let helper = HelperClient::for_home(home)
            .map_err(|_| ModelError::new("credential_helper_unavailable"))?;
        Ok(Self {
            home: home.into(),
            channel,
            id: id.into(),
            auth,
            key: format!("model/{id}/oauth-tokens"),
            helper,
        })
    }
    fn channel(config: &Value, id: &str) -> Result<Value, ModelError> {
        if config["version"] != 2 {
            return Err(ModelError::new("native_legacy_model_config_unsupported"));
        }
        if !config["models"].is_array() {
            return Err(ModelError::new("model_config_invalid"));
        }
        let channels = config["channels"]
            .as_array()
            .ok_or(ModelError::new("model_config_invalid"))?;
        let mut matches = channels.iter().filter(|v| v["id"] == id);
        let channel = matches
            .next()
            .ok_or(ModelError::new("model_account_unavailable"))?;
        if matches.next().is_some() {
            return Err(ModelError::new("model_config_invalid"));
        }
        Ok(channel.clone())
    }
    fn validate(&self) -> Result<(), ModelError> {
        let config = crate::model_config::read_binding(&self.home.join("llm-providers.json"))?;
        self.validate_value(&config)
    }
    fn validate_value(&self, config: &Value) -> Result<(), ModelError> {
        let current = Self::channel(config, &self.id)?;
        if peer_protocol::same_model_config(&current, &self.channel) != Ok(true) {
            return Err(ModelError::new("model_configuration_changed"));
        }
        Ok(())
    }
    async fn transaction(
        &self,
        cancel: &CancellationToken,
    ) -> Result<peer_store::ModelConfigTransaction, ModelError> {
        let guard = crate::model_config::binding_transaction(&self.home, cancel).await?;
        self.validate_value(&guard.snapshot().value)?;
        Ok(guard)
    }
    async fn snapshot(&self, cancel: &CancellationToken) -> Result<CredentialSnapshot, ModelError> {
        if !self
            .helper
            .supports_model_oauth_cas(cancel)
            .await
            .map_err(credential_error)?
        {
            return Err(ModelError::new("model_oauth_helper_upgrade_required"));
        }
        self.helper
            .get_snapshot(&self.key, cancel)
            .await
            .map_err(credential_error)
    }
}
pub async fn status(
    home: &Path,
    id: &str,
    cancel: &CancellationToken,
) -> Result<ModelAccountStatus, ModelError> {
    let account = Account::load(home, id)?;
    let guard = account.transaction(cancel).await?;
    let conditional = account
        .helper
        .supports_model_oauth_cas(cancel)
        .await
        .map_err(credential_error)?;
    let secret = if conditional {
        account
            .helper
            .get_snapshot(&account.key, cancel)
            .await
            .map_err(credential_error)?
            .secret
    } else {
        account
            .helper
            .get(&account.key, cancel)
            .await
            .map_err(credential_error)?
    };
    account.validate()?;
    guard
        .finish()
        .map_err(|_| ModelError::new("model_configuration_changed"))?;
    let mut expires = None;
    let state = match secret {
        None => ModelAccountState::NotLoggedIn,
        Some(secret) => match Token::parse(secret.expose()) {
            Ok(token)
                if token.validate_provider(&account.auth).is_ok()
                    && token.ensure_ready().is_ok() =>
            {
                expires = token.expires();
                if account.auth == "oauth_chatgpt" && token.text("accountId").is_none() {
                    ModelAccountState::RecoveryRequired
                } else if token.current(now_ms()?) {
                    ModelAccountState::Authenticated
                } else if token.text("refresh").is_none() {
                    ModelAccountState::RecoveryRequired
                } else {
                    ModelAccountState::RefreshRequired
                }
            }
            _ => ModelAccountState::RecoveryRequired,
        },
    };
    Ok(ModelAccountStatus {
        channel_id: account.id,
        auth_method: account.auth,
        status: state,
        expires,
    })
}
pub async fn logout(
    home: &Path,
    id: &str,
    cancel: &CancellationToken,
) -> Result<ModelMetadataState, ModelError> {
    let account = Account::load(home, id)?;
    let guard = account.transaction(cancel).await?;
    let snapshot = account.snapshot(cancel).await?;
    account.validate()?;
    if !account
        .helper
        .compare_set(&account.key, snapshot.revision.as_deref(), None, cancel)
        .await
        .map_err(|_| ModelError::new("model_oauth_commit_unknown"))?
    {
        return Err(ModelError::new("model_credential_changed"));
    }
    let after = account
        .snapshot(cancel)
        .await
        .map_err(|_| ModelError::new("model_oauth_commit_unknown"))?;
    if after.secret.is_some() {
        return Err(ModelError::new("model_credential_changed"));
    }
    crate::subscription_catalog::clear(home, id);
    crate::model_oauth::projection::persist(guard, id, &account.auth, None, cancel)
}
pub async fn reconcile(
    home: &Path,
    id: &str,
    cancel: &CancellationToken,
) -> Result<ModelMetadataState, ModelError> {
    let account = Account::load(home, id)?;
    let guard = account.transaction(cancel).await?;
    let before = account.snapshot(cancel).await?;
    let token = before
        .secret
        .as_ref()
        .map(|secret| Token::parse(secret.expose()))
        .transpose()?;
    let current = account.snapshot(cancel).await?;
    if current.revision != before.revision {
        return Err(ModelError::new("model_credential_changed"));
    }
    crate::model_oauth::projection::persist(guard, id, &account.auth, token.as_ref(), cancel)
}
fn callback_error(error: oauth_callback::Error) -> ModelError {
    use oauth_callback::Error;
    ModelError::new(match error {
        Error::Redirect => "model_oauth_redirect_invalid",
        Error::Unavailable => "model_oauth_callback_unavailable",
        Error::State => "model_oauth_state_missing",
        Error::Url => "model_oauth_url_invalid",
        Error::Failed => "model_oauth_callback_failed",
        Error::Timeout => "model_oauth_timeout",
        Error::Limit => "model_oauth_callback_limit",
        Error::Cancelled => "CANCELLED",
        Error::Denied => "model_oauth_denied",
    })
}
fn random() -> Result<zeroize::Zeroizing<String>, ModelError> {
    let mut bytes = zeroize::Zeroizing::new([0u8; 32]);
    getrandom::fill(bytes.as_mut())
        .map_err(|_| ModelError::new("model_oauth_random_unavailable"))?;
    Ok(zeroize::Zeroizing::new(
        URL_SAFE_NO_PAD.encode(bytes.as_ref()),
    ))
}
pub(crate) async fn acquire_token(
    home: &Path,
    auth: &str,
    cancel: &CancellationToken,
    present: impl FnOnce(&peer_protocol::ModelAuthorizationPrompt) -> Result<(), ModelError>,
) -> Result<Token, ModelError> {
    let descriptor = provider(auth).ok_or(ModelError::new("native_model_auth_unsupported"))?;
    if descriptor["login"]["kind"] == "device" {
        return device::authorize_token(home, auth, cancel, present).await;
    }
    let config = LoginConfig::load(home, descriptor)?;
    let verifier = random()?;
    let state = random()?;
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let (listener, redirect) = oauth_callback::listen(&config.redirect)
        .await
        .map_err(callback_error)?;
    let mut authorization = config.authorization;
    {
        let mut query = authorization.query_pairs_mut();
        for (key, value) in descriptor["login"]["parameters"]
            .as_object()
            .into_iter()
            .flatten()
        {
            query.append_pair(
                key,
                value
                    .as_str()
                    .ok_or(ModelError::new("model_oauth_config_invalid"))?,
            );
        }
        query
            .append_pair("client_id", descriptor["clientId"].as_str().unwrap())
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", &redirect)
            .append_pair(
                "scope",
                descriptor["login"]["scope"]
                    .as_str()
                    .ok_or(ModelError::new("model_oauth_config_invalid"))?,
            )
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", &state);
    }
    if cancel.is_cancelled() {
        return Err(ModelError::new("CANCELLED"));
    }
    present(&peer_protocol::ModelAuthorizationPrompt {
        authorization_url: authorization.to_string(),
        user_code: None,
        expires_at: None,
    })?;
    let callback = oauth_callback::wait(
        listener,
        &redirect,
        authorization.as_str(),
        cancel,
        config.wait,
        true,
    )
    .await
    .map_err(callback_error)?;
    let callback =
        Url::parse(&callback).map_err(|_| ModelError::new("model_oauth_callback_failed"))?;
    let code = zeroize::Zeroizing::new(
        callback
            .query_pairs()
            .find(|(k, _)| k == "code")
            .unwrap()
            .1
            .into_owned(),
    );
    let mut form = Url::parse("https://unused.invalid").unwrap();
    {
        let mut query = form.query_pairs_mut();
        query
            .append_pair("grant_type", "authorization_code")
            .append_pair("client_id", descriptor["clientId"].as_str().unwrap())
            .append_pair("code", &code)
            .append_pair("redirect_uri", &redirect)
            .append_pair("code_verifier", &verifier);
        if let Some(secret) = descriptor["clientSecret"].as_str() {
            query.append_pair("client_secret", secret);
        }
    }
    let form = zeroize::Zeroizing::new(form.query().unwrap().to_owned());
    let network = crate::network::Network::new().map_err(|e| ModelError::new(e.0))?;
    let response = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(ModelError::new("CANCELLED")),
        result = token_http::request(&network, cancel, &config.token, &form, None) => {
            result.map_err(|_| ModelError::new("model_oauth_exchange_failed"))?
        }
    };
    Token::login(&response, auth, now_ms()?)
}

pub struct InteractiveOAuthResult {
    pub provider: serde_json::Value,
    pub models: Option<Vec<serde_json::Value>>,
}

/// Complete an interactive OAuth login (PKCE or Device Flow) against either an
/// existing provider `existing_id` or a draft config `draft`.
///
/// The acquired OAuth token stays strictly inside `peer-runtime`, is persisted
/// via `HelperClient` Vault under a guarded transaction, and scrubbed on drop.
pub async fn run_interactive_oauth(
    home: &Path,
    existing_id: Option<&str>,
    draft: Option<&serde_json::Value>,
    auth_method: &str,
    cancel: &CancellationToken,
    present: impl FnOnce(&peer_protocol::ModelAuthorizationPrompt) -> Result<(), ModelError>,
    on_token_ready: impl FnOnce(),
) -> Result<InteractiveOAuthResult, String> {
    if existing_id.is_none() && draft.is_none() {
        return Err("provider id or draft required".to_owned());
    }
    if let Some(d) = draft
        && crate::model_config::catalog_data::retired_model_config_code(d).is_some()
    {
        return Err(format!("unsupported_oauth_method:{auth_method}"));
    }
    if !matches!(auth_method, "oauth_chatgpt" | "oauth_grok") {
        return Err(format!("unsupported_oauth_method:{auth_method}"));
    }
    let token = acquire_token(home, auth_method, cancel, present)
        .await
        .map_err(|e| e.code.to_owned())?;
    on_token_ready();

    let mut provider = crate::model_config::crud::commit_oauth_login(
        home,
        existing_id,
        draft,
        auth_method,
        &token,
        cancel,
    )
    .await?;

    let mut models = None;
    if auth_method == "oauth_grok"
        && let Some(access) = token.text("access")
        && let Ok(catalog) = crate::model_config::models_catalog::list_grok_models_with_token(
            home,
            provider.get("baseUrl").and_then(serde_json::Value::as_str),
            access,
            cancel,
        )
        .await
        && let Some(list) = catalog.get("models").and_then(serde_json::Value::as_array)
    {
        let preferred = list
            .iter()
            .find(|m| m.get("id").and_then(serde_json::Value::as_str) == Some("grok-4.5"))
            .or_else(|| list.first());
        if let Some(pref) = preferred
            && let Some(pref_id) = pref.get("id").and_then(serde_json::Value::as_str)
            && provider.get("model").and_then(serde_json::Value::as_str) != Some(pref_id)
            && let Some(target_id) = provider.get("id").and_then(serde_json::Value::as_str)
        {
            let mut patch = serde_json::Map::new();
            patch.insert("model".into(), serde_json::json!(pref_id));
            if let Some(cw) = pref.get("contextWindow").filter(|v| !v.is_null()) {
                patch.insert("contextWindow".into(), cw.clone());
            }
            if let Some(sv) = pref.get("supportsVision").filter(|v| !v.is_null()) {
                patch.insert("supportsVision".into(), sv.clone());
            }
            if let Some(sr) = pref.get("supportsReasoning").filter(|v| !v.is_null()) {
                patch.insert("supportsReasoning".into(), sr.clone());
            }
            if let Ok(updated) = crate::model_config::crud::update_provider(
                home,
                target_id,
                &serde_json::Value::Object(patch),
                cancel,
            )
            .await
            {
                provider = updated;
            }
        }
        models = Some(list.clone());
    }

    Ok(InteractiveOAuthResult { provider, models })
}

pub async fn refresh_channel_oauth(
    home: &Path,
    group_id: &str,
    auth_method: &str,
    cancel: &CancellationToken,
) -> Result<bool, ModelError> {
    if !matches!(auth_method, "oauth_chatgpt" | "oauth_grok") {
        return Err(ModelError::new("native_model_auth_unsupported"));
    }
    let config = crate::model_config::read_binding(&home.join("llm-providers.json"))?;
    let channel = Account::channel(&config, group_id)?;
    let before_expires = channel["oauthExpires"].as_u64();
    let binding = crate::model_config::ModelBinding::for_catalog(home, &channel);
    let key = format!("model/{group_id}/oauth-tokens");
    let oauth =
        crate::model_oauth::ModelOAuth::load(home, &key, auth_method, binding, cancel).await?;
    let _ = oauth.access(cancel).await?;
    let after = crate::model_config::read_binding(&home.join("llm-providers.json")).ok();
    let after_expires = after
        .as_ref()
        .and_then(|cfg| Account::channel(cfg, group_id).ok())
        .and_then(|ch| ch["oauthExpires"].as_u64());
    Ok(after_expires.is_some() && after_expires != before_expires)
}

pub async fn authorize(
    home: &Path,
    id: &str,
    cancel: &CancellationToken,
    present: impl FnOnce(&peer_protocol::ModelAuthorizationPrompt) -> Result<(), ModelError>,
) -> Result<ModelMetadataState, ModelError> {
    let account = Account::load(home, id)?;
    let guard = account.transaction(cancel).await?;
    let before = account.snapshot(cancel).await?;
    guard
        .finish()
        .map_err(|_| ModelError::new("model_configuration_changed"))?;
    let descriptor = provider(&account.auth).unwrap();
    if descriptor["login"]["kind"] == "device" {
        return device::authorize(&account, &before, cancel, present).await;
    }
    let config = LoginConfig::load(home, descriptor)?;
    let verifier = random()?;
    let state = random()?;
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let (listener, redirect) = oauth_callback::listen(&config.redirect)
        .await
        .map_err(callback_error)?;
    let mut authorization = config.authorization;
    {
        let mut query = authorization.query_pairs_mut();
        for (key, value) in descriptor["login"]["parameters"]
            .as_object()
            .into_iter()
            .flatten()
        {
            query.append_pair(
                key,
                value
                    .as_str()
                    .ok_or(ModelError::new("model_oauth_config_invalid"))?,
            );
        }
        query
            .append_pair("client_id", descriptor["clientId"].as_str().unwrap())
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", &redirect)
            .append_pair(
                "scope",
                descriptor["login"]["scope"]
                    .as_str()
                    .ok_or(ModelError::new("model_oauth_config_invalid"))?,
            )
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", &state);
    }
    account.validate()?;
    if cancel.is_cancelled() {
        return Err(ModelError::new("CANCELLED"));
    }
    present(&peer_protocol::ModelAuthorizationPrompt {
        authorization_url: authorization.to_string(),
        user_code: None,
        expires_at: None,
    })?;
    let callback = oauth_callback::wait(
        listener,
        &redirect,
        authorization.as_str(),
        cancel,
        config.wait,
        true,
    )
    .await
    .map_err(callback_error)?;
    let callback =
        Url::parse(&callback).map_err(|_| ModelError::new("model_oauth_callback_failed"))?;
    let code = zeroize::Zeroizing::new(
        callback
            .query_pairs()
            .find(|(k, _)| k == "code")
            .unwrap()
            .1
            .into_owned(),
    );
    let mut form = Url::parse("https://unused.invalid").unwrap();
    {
        let mut query = form.query_pairs_mut();
        query
            .append_pair("grant_type", "authorization_code")
            .append_pair("client_id", descriptor["clientId"].as_str().unwrap())
            .append_pair("code", &code)
            .append_pair("redirect_uri", &redirect)
            .append_pair("code_verifier", &verifier);
        if let Some(secret) = descriptor["clientSecret"].as_str() {
            query.append_pair("client_secret", secret);
        }
    }
    let form = zeroize::Zeroizing::new(form.query().unwrap().to_owned());
    let guard = account.transaction(cancel).await?;
    let current = account.snapshot(cancel).await?;
    if current.revision != before.revision {
        return Err(ModelError::new("model_credential_changed"));
    }
    guard
        .finish()
        .map_err(|_| ModelError::new("model_configuration_changed"))?;
    let network = crate::network::Network::new().map_err(|e| ModelError::new(e.0))?;
    let response = tokio::select! {biased;_=cancel.cancelled()=>return Err(ModelError::new("CANCELLED")), result=token_http::request(&network,cancel,&config.token,&form,None)=>result.map_err(|_|ModelError::new("model_oauth_exchange_failed"))?};
    let token = Token::login(&response, &account.auth, now_ms()?)?;
    account.commit(&before, token, cancel).await
}
impl Account {
    async fn commit(
        &self,
        before: &CredentialSnapshot,
        token: Token,
        cancel: &CancellationToken,
    ) -> Result<ModelMetadataState, ModelError> {
        let tokens = token.serialize()?;
        let guard = self.transaction(cancel).await?;
        if !self
            .helper
            .compare_set(&self.key, before.revision.as_deref(), Some(&tokens), cancel)
            .await
            .map_err(|_| ModelError::new("model_oauth_commit_unknown"))?
        {
            return Err(ModelError::new("model_credential_changed"));
        }
        let current = self
            .snapshot(cancel)
            .await
            .map_err(|_| ModelError::new("model_oauth_commit_unknown"))?;
        if current.secret.as_ref().is_none_or(|s| {
            Sha256::digest(s.expose().as_bytes()) != Sha256::digest(tokens.as_bytes())
        }) {
            return Err(ModelError::new("model_oauth_commit_unknown"));
        }
        crate::subscription_catalog::clear(&self.home, &self.id);
        // The Vault readback already proved the credential update. A later config
        // incident cannot turn that fact into a claim that login did not commit.
        if self.validate().is_err() {
            return Ok(ModelMetadataState::CommitUnknown);
        }
        crate::model_oauth::projection::persist(guard, &self.id, &self.auth, Some(&token), cancel)
    }
}

#[cfg(test)]
#[tokio::test]
async fn semantic_account_binding_rechecks_the_locked_channel() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let cfg = json!({"version":2,"channels":[{"id":"g","authMethod":"oauth_chatgpt","customHeaders":{"X-Key":"a","x-key":"b"},"extra":[{"x":1,"y":2}]}],"models":[]});
    let account = Account {
        home: home.into(),
        channel: Account::channel(&cfg, "g").unwrap(),
        id: "g".into(),
        auth: "oauth_chatgpt".into(),
        key: "fixture".into(),
        helper: HelperClient::new(&home.join("unused"), home, Duration::from_secs(1)).unwrap(),
    };
    let path = home.join("llm-providers.json");
    let mut now = cfg.clone();
    now["channels"][0]["extra"][0] = json!({"y":2,"x":1});
    now["channels"][0]["oauthAccountId"] = json!("hint");
    std::fs::write(&path, now.to_string()).unwrap();
    account.validate().unwrap();
    account
        .transaction(&CancellationToken::new())
        .await
        .unwrap()
        .finish()
        .unwrap();
    for (key, value) in [
        ("customHeaders", json!({"x-key":"b","X-Key":"a"})),
        ("authMethod", json!("api_key")),
        ("source", json!("changed")),
        ("extra", json!([{"x":1.0,"y":2}])),
    ] {
        let mut changed = cfg.clone();
        changed["channels"][0][key] = value;
        std::fs::write(&path, changed.to_string()).unwrap();
        assert!(account.validate().is_err());
        assert!(
            account
                .transaction(&CancellationToken::new())
                .await
                .is_err()
        );
    }
}

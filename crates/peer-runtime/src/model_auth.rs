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
pub mod subscription;
#[cfg(all(
    feature = "local-daily",
    target_os = "macos",
    not(feature = "local-acceptance")
))]
mod relogin;
#[cfg(all(
    feature = "local-daily",
    target_os = "macos",
    not(feature = "local-acceptance")
))]
pub use relogin::reauthorize_subscription;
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
/// Only the account service can establish a current subscription state.
/// The directory fields are intentionally not rewritten after a renewal.
pub fn subscription_state(status: Option<&ModelAccountStatus>) -> &'static str {
    match status.map(|s| &s.status) {
        Some(ModelAccountState::Authenticated) => "connected",
        Some(ModelAccountState::RefreshRequired) => "expired",
        Some(ModelAccountState::NotLoggedIn) => "disconnected",
        Some(ModelAccountState::RecoveryRequired) => "recovery_required",
        None => "unavailable",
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
                if account.auth == "oauth_chatgpt"
                    && (token.text("accountId").is_none()
                        || account.channel["oauthAccountId"]
                            .as_str()
                            .is_some_and(|id| Some(id) != token.text("accountId")))
                {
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
    crate::model_config::require_direct_writer()?;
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
    crate::model_config::require_direct_writer()?;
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
    crate::model_config::require_direct_writer().map_err(|e| e.code.to_owned())?;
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

    let provider = crate::model_config::crud::commit_oauth_login(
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
    crate::model_config::require_direct_writer()?;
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
    crate::model_config::require_direct_writer()?;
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
        let guard = self.transaction(cancel).await?;
        self.replace_credential(before, &token, cancel).await?;
        crate::subscription_catalog::clear(&self.home, &self.id);
        if self.validate().is_err() {
            return Ok(ModelMetadataState::CommitUnknown);
        }
        crate::model_oauth::projection::persist(guard, &self.id, &self.auth, Some(&token), cancel)
    }

    // Both callers hold the original configuration transaction and use only
    // the revision read before the browser interaction.
    async fn replace_credential(
        &self,
        before: &CredentialSnapshot,
        token: &Token,
        cancel: &CancellationToken,
    ) -> Result<(), ModelError> {
        let tokens = token.serialize()?;
        let (applied, receipt) = self
            .helper
            .compare_set_versioned(&self.key, before.revision.as_deref(), Some(&tokens), cancel)
            .await
            .map_err(|_| ModelError::new("model_oauth_commit_unknown"))?;
        if !applied {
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
        if current.revision.is_none()
            || current.revision != receipt
            || current.revision == before.revision
        {
            return Err(ModelError::new("model_oauth_commit_unknown"));
        }
        Ok(())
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

#[cfg(test)]
#[tokio::test]
async fn stage3_joint_model_auth_isolation_and_semantic_boundaries() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let path = home.join("llm-providers.json");
    let cancel = CancellationToken::new();

    // 1. Non-binding model_config::read now rejects duplicate keys in sync with #809 ModelConfigStore.
    let dup = r#"{"version":2,"channels":[{"id":"g","id":"g"}],"models":[]}"#;
    std::fs::write(&path, dup).unwrap();
    assert!(crate::model_config::read(&path).is_err());
    assert!(crate::model_config::read_binding(&path).is_err());

    // 2. All 5 model_auth direct-write entrypoints are blocked by #809 isolation guard without modifying file.
    let seed = json!({
        "version": 2,
        "channels": [{
            "id": "g",
            "name": "G",
            "authMethod": "oauth_chatgpt",
            "baseUrl": "https://chatgpt.com/backend-api",
            "customHeaders": {"X-Test": "1", "x-test": "2"},
            "extra": {"a": 1, "b": 2, "arr": [1, 2], "emptyObj": {}, "emptyArr": []}
        }],
        "models": [{
            "id": "m1",
            "groupId": "g",
            "name": "M1",
            "model": "gpt-5",
            "provider": "openai",
            "authMethod": "oauth_chatgpt",
            "baseUrl": "https://chatgpt.com/backend-api",
            "customHeaders": {"X-Test": "1", "x-test": "2"},
            "extra": {"a": 1, "b": 2, "arr": [1, 2], "emptyObj": {}, "emptyArr": []}
        }]
    });
    let seed_raw = serde_json::to_string(&seed).unwrap();
    std::fs::write(&path, &seed_raw).unwrap();

    assert_eq!(
        logout(home, "g", &cancel).await.unwrap_err().code,
        "model_directory_isolation_required"
    );
    assert_eq!(
        reconcile(home, "g", &cancel).await.unwrap_err().code,
        "model_directory_isolation_required"
    );
    assert_eq!(
        refresh_channel_oauth(home, "g", "oauth_chatgpt", &cancel)
            .await
            .unwrap_err()
            .code,
        "model_directory_isolation_required"
    );
    assert_eq!(
        authorize(home, "g", &cancel, |_| Ok(()))
            .await
            .unwrap_err()
            .code,
        "model_directory_isolation_required"
    );
    assert_eq!(
        run_interactive_oauth(
            home,
            Some("g"),
            None,
            "oauth_chatgpt",
            &cancel,
            |_| Ok(()),
            || {}
        )
        .await
        .err()
        .as_deref(),
        Some("model_directory_isolation_required")
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), seed_raw);
    assert!(!home.join("llm-providers.json.lock").exists());

    // 3. Combined #812 same_model_config + #809 edit_directory stamps across positive/negative boundaries.
    let scope = uuid::Uuid::nil();
    let stamp = |doc: &Value, field: &str| -> String {
        std::fs::write(&path, serde_json::to_string(doc).unwrap()).unwrap();
        let (dir_view, _) = crate::model_config::crud::edit_directory(home, scope).unwrap();
        dir_view["conditions"]["m1"][field]
            .as_str()
            .unwrap()
            .to_owned()
    };

    let base_rename = stamp(&seed, "rename");
    // Ordinary nested object reorder: same_model_config == Ok(true) AND rename stamp identical.
    let mut reordered = seed.clone();
    reordered["channels"][0]["extra"] =
        json!({"emptyArr": [], "emptyObj": {}, "arr": [1, 2], "b": 2, "a": 1});
    reordered["models"][0]["extra"] =
        json!({"emptyArr": [], "emptyObj": {}, "arr": [1, 2], "b": 2, "a": 1});
    assert_eq!(
        peer_protocol::same_model_config(&seed["channels"][0], &reordered["channels"][0]),
        Ok(true)
    );
    assert_eq!(stamp(&reordered, "rename"), base_rename);

    // Array reorder: MUST differ in BOTH same_model_config and edit_stamp.
    let mut arr_reordered = seed.clone();
    arr_reordered["channels"][0]["extra"]["arr"] = json!([2, 1]);
    arr_reordered["models"][0]["extra"]["arr"] = json!([2, 1]);
    assert_eq!(
        peer_protocol::same_model_config(&seed["channels"][0], &arr_reordered["channels"][0]),
        Ok(false)
    );
    assert_ne!(stamp(&arr_reordered, "rename"), base_rename);

    // Empty {} vs [] vs missing vs null: strictly distinct.
    let mut null_vs_missing = seed.clone();
    null_vs_missing["channels"][0]["extra"]["emptyObj"] = json!(null);
    null_vs_missing["models"][0]["extra"]["emptyObj"] = json!(null);
    assert_eq!(
        peer_protocol::same_model_config(&seed["channels"][0], &null_vs_missing["channels"][0]),
        Ok(false)
    );
    assert_ne!(stamp(&null_vs_missing, "rename"), base_rename);

    let mut obj_vs_arr = seed.clone();
    obj_vs_arr["channels"][0]["extra"]["emptyObj"] = json!([]);
    obj_vs_arr["models"][0]["extra"]["emptyObj"] = json!([]);
    assert_eq!(
        peer_protocol::same_model_config(&seed["channels"][0], &obj_vs_arr["channels"][0]),
        Ok(false)
    );
    assert_ne!(stamp(&obj_vs_arr, "rename"), base_rename);

    // Effective customHeaders case-variant order: MUST differ in BOTH same_model_config and edit_stamp.
    let mut header_reordered = seed.clone();
    header_reordered["channels"][0]["customHeaders"] = json!({"x-test": "2", "X-Test": "1"});
    header_reordered["models"][0]["customHeaders"] = json!({"x-test": "2", "X-Test": "1"});
    assert_eq!(
        peer_protocol::same_model_config(&seed["channels"][0], &header_reordered["channels"][0]),
        Ok(false)
    );
    assert_ne!(stamp(&header_reordered, "rename"), base_rename);

    // Numeric boundaries:
    // (a) Ordinary metadata: -0.0 vs 0.0 equal in BOTH same_model_config and edit_stamp,
    //     while integer 0 vs float 0.0 remain distinct in same_model_config.
    let mut pos_zero = seed.clone();
    pos_zero["channels"][0]["extra"]["z"] = json!(0.0_f64);
    pos_zero["models"][0]["extra"]["z"] = json!(0.0_f64);
    let mut neg_zero = seed.clone();
    neg_zero["channels"][0]["extra"]["z"] = json!(-0.0_f64);
    neg_zero["models"][0]["extra"]["z"] = json!(-0.0_f64);
    let mut int_zero = seed.clone();
    int_zero["channels"][0]["extra"]["z"] = json!(0_u64);
    assert_eq!(
        peer_protocol::same_model_config(&pos_zero["channels"][0], &neg_zero["channels"][0]),
        Ok(true)
    );
    assert_eq!(stamp(&pos_zero, "rename"), stamp(&neg_zero, "rename"));
    assert_eq!(
        peer_protocol::same_model_config(&pos_zero["channels"][0], &int_zero["channels"][0]),
        Ok(false)
    );

    // (b) Effective customHeaders: -0.0 vs 0.0 differ in BOTH same_model_config (f64::to_bits) and edit_stamp.
    let mut hdr_pos = seed.clone();
    hdr_pos["channels"][0]["customHeaders"] = json!({"X-Num": 0.0_f64});
    hdr_pos["models"][0]["customHeaders"] = json!({"X-Num": 0.0_f64});
    let mut hdr_neg = seed.clone();
    hdr_neg["channels"][0]["customHeaders"] = json!({"X-Num": -0.0_f64});
    hdr_neg["models"][0]["customHeaders"] = json!({"X-Num": -0.0_f64});
    assert_eq!(
        peer_protocol::same_model_config(&hdr_pos["channels"][0], &hdr_neg["channels"][0]),
        Ok(false)
    );
    assert_ne!(stamp(&hdr_pos, "rename"), stamp(&hdr_neg, "rename"));

    // OAuth hint update is ignored by same_model_config (binding stays valid).
    let mut with_hint = seed.clone();
    with_hint["channels"][0]["oauthAccountId"] = json!("acct-hint");
    assert_eq!(
        peer_protocol::same_model_config(&seed["channels"][0], &with_hint["channels"][0]),
        Ok(true)
    );

    // Unrelated update via #809 CAS store (changing another channel/model) preserves ModelBinding!
    let mut two_chan = seed.clone();
    two_chan["channels"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id": "b", "name": "B", "authMethod": "api_key"}));
    two_chan["models"].as_array_mut().unwrap().push(json!({
        "id": "m2", "groupId": "b", "name": "M2", "model": "other", "isDefault": false
    }));
    std::fs::write(&path, serde_json::to_string(&two_chan).unwrap()).unwrap();
    let binding =
        crate::model_config::ModelBinding::new(home, &two_chan, &json!({"modelProviderId": "m1"}))
            .unwrap();
    let tx = peer_store::ModelConfigStore::new(home)
        .begin(Duration::ZERO, None)
        .unwrap();
    let rev = tx.snapshot().source_revision.clone();
    let mut updated = tx.snapshot().value.clone();
    updated["models"][1]["isDefault"] = json!(true);
    tx.commit_checked(&rev, &updated, None, || Ok(())).unwrap();
    binding.validate().unwrap();
    binding
        .transaction(&cancel)
        .await
        .unwrap()
        .finish()
        .unwrap();
}

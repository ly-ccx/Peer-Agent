//! Model OAuth stays in the native host. A successful refresh is committed
//! conditionally in Helper before the token can enter a model request.
use crate::{
    CancellationToken,
    credentials::{HelperClient, Secret},
    model::ModelError,
    model_config::ModelBinding,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{path::Path, sync::OnceLock, time::Duration};
pub mod catalog;
pub(crate) mod projection;
#[cfg(test)]
mod tests;
pub(crate) mod token;
pub(crate) mod token_http;
use token::Token;
fn registry() -> &'static Value {
    static DATA: OnceLock<Value> = OnceLock::new();
    DATA.get_or_init(|| {
        serde_json::from_str(include_str!(
            "../../../packages/protocol/contracts/native-cli/model-oauth-registry.json"
        ))
        .expect("verified model OAuth contract")
    })
}
pub(crate) fn provider(auth: &str) -> Option<&'static Value> {
    registry()["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["authMethod"] == auth)
}
pub(crate) fn context_window(
    auth: &str,
    model: &str,
    values: &Value,
) -> Result<Option<u64>, ModelError> {
    if auth != "oauth_chatgpt" {
        return Ok(None);
    }
    if !catalog::safe_id(model) {
        return Err(ModelError::new("model_selection_invalid"));
    }
    let Some(metadata) = registry()["subscriptionCatalog"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == model)
    else {
        return Ok(Some(128_000));
    };
    let definition = metadata["modelOptions"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|v| v["id"] == "contextTier" && v["kind"] == "select");
    let Some(definition) = definition else {
        return Ok(metadata["contextWindow"].as_u64());
    };
    let selected = values
        .get("contextTier")
        .filter(|v| !v.is_null())
        .unwrap_or(&definition["defaultValue"]);
    let choices = definition["choices"]
        .as_array()
        .ok_or(ModelError::new("model_subscription_unavailable"))?;
    let equals = |left: &Value, right: &Value| {
        if left.is_number() && right.is_number() {
            left.as_f64() == right.as_f64()
        } else {
            left == right
        }
    };
    let choice = choices
        .iter()
        .find(|v| equals(&v["value"], selected))
        .or_else(|| {
            choices
                .iter()
                .find(|v| v["value"] == definition["defaultValue"])
        })
        .or_else(|| choices.first());
    Ok(choice
        .and_then(|v| v["contextWindow"].as_u64())
        .or_else(|| metadata["contextWindow"].as_u64()))
}
pub(crate) fn now_ms() -> Result<u64, ModelError> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|v| v.as_millis() as u64)
        .map_err(|_| ModelError::new("model_oauth_clock_invalid"))
}
fn stamp(secret: &Secret, revision: Option<&str>) -> String {
    format!(
        "{:x}:{}",
        Sha256::digest(secret.expose().as_bytes()),
        revision.unwrap_or("legacy")
    )
}
pub(crate) struct Access {
    pub secret: Secret,
    pub account: Option<String>,
    pub account_header: Option<String>,
}
/// Usage observations may read an already usable token. Account refresh and
/// its credential CAS remain owned by the model/provider authorization flow.
pub(crate) async fn read_usage_access(
    home: &Path,
    key: &str,
    auth: &str,
    binding: &ModelBinding,
    cancel: &CancellationToken,
) -> Result<Access, &'static str> {
    let helper = HelperClient::for_home(home).map_err(|_| "account_state_unavailable")?;
    read_usage_access_with_helper(&helper, key, auth, binding, cancel).await
}

pub(crate) async fn read_usage_access_with_helper(
    helper: &HelperClient,
    key: &str,
    auth: &str,
    binding: &ModelBinding,
    cancel: &CancellationToken,
) -> Result<Access, &'static str> {
    binding.validate().map_err(|_| "account_changed")?;
    let secret = helper
        .get(key, cancel)
        .await
        .map_err(crate::usage_snapshot::credential_failure)?
        .ok_or("auth_expired")?;
    binding.validate().map_err(|_| "account_changed")?;
    let token = Token::parse(secret.expose()).map_err(|_| "auth_expired")?;
    token.validate_provider(auth).map_err(|_| "auth_expired")?;
    token.ensure_ready().map_err(|_| "oauth_refresh_pending")?;
    if !token
        .expires()
        .is_some_and(|at| now_ms().is_ok_and(|now| now < at))
    {
        return Err("auth_expired");
    }
    Ok(Access {
        secret: token.access().map_err(|_| "auth_expired")?,
        account: token.account(),
        account_header: None,
    })
}

/// A same-account version transition within one foreground attempt. Never
/// serialized, cloned, committed to the input queue, or reusable as authority.
pub struct AccountRenewal {
    attempt: String,
    original: String,
    observed: String,
}
impl AccountRenewal {
    pub fn sources(&self, home: &Path, attempt: &str) -> Option<(&str, &str)> {
        (attempt == self.attempt
            && peer_store::usage_accounts::UsageAccounts::source_revision(home).ok()?
                == self.observed)
            .then_some((&self.original, &self.observed))
    }
}
type CheckRenewal<'a> = &'a (dyn Fn(&AccountRenewal) -> bool + Sync);
pub(crate) struct ModelOAuth {
    helper: HelperClient,
    key: String,
    auth: String,
    binding: ModelBinding,
    network: crate::network::Network,
    token_url: reqwest::Url,
    state: tokio::sync::Mutex<String>,
    source_revision: String,
    cas: bool,
    account: Option<String>,
}
impl ModelOAuth {
    pub(crate) async fn load(
        home: &Path,
        key: &str,
        auth: &str,
        binding: ModelBinding,
        cancel: &CancellationToken,
    ) -> Result<Self, ModelError> {
        let helper = HelperClient::for_home(home)
            .map_err(|_| ModelError::new("credential_helper_unavailable"))?;
        Self::load_with_helper(home, key, auth, binding, helper, cancel).await
    }
    async fn load_with_helper(
        home: &Path,
        key: &str,
        auth: &str,
        binding: ModelBinding,
        helper: HelperClient,
        cancel: &CancellationToken,
    ) -> Result<Self, ModelError> {
        let provider = provider(auth).ok_or(ModelError::new("native_model_auth_unsupported"))?;
        let guard = binding.transaction(cancel).await?;
        let cas = helper
            .supports_model_oauth_cas(cancel)
            .await
            .map_err(|_| ModelError::new("model_credential_unavailable"))?;
        let (secret, revision) = if cas {
            let snapshot = helper
                .get_snapshot(key, cancel)
                .await
                .map_err(|_| ModelError::new("model_credential_unavailable"))?;
            (snapshot.secret, snapshot.revision)
        } else {
            (
                helper
                    .get(key, cancel)
                    .await
                    .map_err(|_| ModelError::new("model_credential_unavailable"))?,
                None,
            )
        };
        let secret = secret.ok_or(ModelError::new("model_credential_missing"))?;
        let token = Token::parse(secret.expose())?;
        token.validate_provider(auth)?;
        token.ensure_ready()?;
        let network = crate::network::Network::new().map_err(|e| ModelError::new(e.0))?;
        let (_, token_url) = endpoints(home, auth, provider["baseUrl"].as_str().unwrap())?;
        let source_revision = guard.snapshot().source_revision.clone();
        guard
            .finish()
            .map_err(|_| ModelError::new("model_configuration_changed"))?;
        Ok(Self {
            helper,
            key: key.into(),
            auth: auth.into(),
            binding,
            network,
            token_url,
            source_revision,
            state: tokio::sync::Mutex::new(stamp(&secret, revision.as_deref())),
            cas,
            account: token.account(),
        })
    }
    pub(crate) async fn access(&self, cancel: &CancellationToken) -> Result<Access, ModelError> {
        self.access_inner(cancel, false).await
    }
    /// No token or refresh authority is attached to a model clone. The ordinary
    /// request, all catalog probes and all later calls stay read-only.
    #[cfg(any(
        test,
        all(
            feature = "local-daily",
            target_os = "macos",
            not(feature = "local-acceptance")
        )
    ))]
    pub(crate) async fn prepare_manual_chat(
        &self,
        cancel: &CancellationToken,
        attempt: &str,
        current: CheckRenewal<'_>,
    ) -> Result<Option<AccountRenewal>, ModelError> {
        if self.auth != "oauth_chatgpt" {
            return Ok(None);
        }
        self.checked_access(cancel, false, Some((attempt, current)))
            .await
            .map(|(_, r)| r)
    }
    async fn access_inner(
        &self,
        cancel: &CancellationToken,
        force: bool,
    ) -> Result<Access, ModelError> {
        self.checked_access(cancel, force, None)
            .await
            .map(|(a, _)| a)
    }
    async fn checked_access(
        &self,
        cancel: &CancellationToken,
        force: bool,
        manual: Option<(&str, CheckRenewal<'_>)>,
    ) -> Result<(Access, Option<AccountRenewal>), ModelError> {
        let mut receipt = None;
        let mut expected = tokio::select! { biased; _=cancel.cancelled()=>return Err(ModelError::new("CANCELLED")), state=self.state.lock()=>state };
        let guard = self.binding.transaction(cancel).await?;
        let (secret, revision) = if self.cas {
            let snapshot = self
                .helper
                .get_snapshot(&self.key, cancel)
                .await
                .map_err(|_| ModelError::new("model_credential_unavailable"))?;
            (snapshot.secret, snapshot.revision)
        } else {
            (
                self.helper
                    .get(&self.key, cancel)
                    .await
                    .map_err(|_| ModelError::new("model_credential_unavailable"))?,
                None,
            )
        };
        let secret = secret.ok_or(ModelError::new("model_credential_changed"))?;
        if stamp(&secret, revision.as_deref()) != *expected {
            return Err(ModelError::new("model_credential_changed"));
        }
        let mut token = Token::parse(secret.expose())?;
        token.validate_provider(&self.auth)?;
        token.ensure_ready()?;
        if force || !token.current(now_ms()?) {
            // ADR 183 §6 permits just a conditional Helper renewal, never
            // a model directory write. An ordinary or forced read has no grant.
            let Some((attempt, current)) =
                manual.filter(|_| !force && self.auth == "oauth_chatgpt")
            else {
                return Err(ModelError::new("model_directory_isolation_required"));
            };
            if self.key != format!("model/{}/oauth-tokens", self.binding.channel_id())
                || !self.binding.selected_subscription(self.account.as_deref())
                || token.account() != self.account
                || guard.snapshot().source_revision != self.source_revision
            {
                return Err(ModelError::new("model_oauth_binding_changed"));
            }
            if !self.cas
                || revision.is_none()
                || !self
                    .helper
                    .supports_model_oauth_cas(cancel)
                    .await
                    .map_err(|_| ModelError::new("model_credential_unavailable"))?
            {
                return Err(ModelError::new("model_oauth_helper_upgrade_required"));
            }
            let form = token.refresh_form(provider(&self.auth).unwrap())?;
            self.binding.validate()?;
            let pending = token.reservation(&self.auth, now_ms()?)?;
            let original = self.binding.account_source()?;
            let mut renewal = AccountRenewal {
                attempt: attempt.to_owned(),
                observed: original.clone(),
                original,
            };
            if cancel.is_cancelled() || !current(&renewal) {
                return Err(ModelError::new("model_oauth_admission_changed"));
            }
            let (reserved, reservation) = self
                .helper
                .compare_set_versioned(&self.key, revision.as_deref(), Some(&pending), cancel)
                .await
                .map_err(|_| ModelError::new("model_oauth_reservation_unknown"))?;
            if !reserved {
                return Err(ModelError::new("model_credential_changed"));
            }
            renewal.observed = self.binding.account_source()?;
            let claim = self
                .helper
                .get_snapshot(&self.key, cancel)
                .await
                .map_err(|_| ModelError::new("model_oauth_reservation_unknown"))?;
            if claim.secret.as_ref().is_none_or(|value| {
                Sha256::digest(value.expose().as_bytes()) != Sha256::digest(pending.as_bytes())
            }) {
                return Err(ModelError::new("model_credential_changed"));
            }
            let claim_revision = claim.revision;
            if claim_revision.is_none()
                || claim_revision == revision
                || claim_revision != reservation
            {
                return Err(ModelError::new("model_oauth_reservation_unknown"));
            }
            self.binding.validate()?;
            guard
                .finish()
                .map_err(|_| ModelError::new("model_oauth_reservation_unknown"))?;
            let started = std::sync::atomic::AtomicBool::new(false);
            let refresh = async {
                token_http::request(
                    &self.network,
                    cancel,
                    &self.token_url,
                    &form,
                    Some((&started, &|| {
                        current(&renewal) && self.binding.current_source(&self.source_revision)
                    })),
                )
                .await
            };
            let response = tokio::select! { biased; _=cancel.cancelled()=>Err(ModelError::new("CANCELLED")), result=tokio::time::timeout(Duration::from_secs(15),refresh)=>result.unwrap_or_else(|_|Err(ModelError::new("model_oauth_refresh_timeout"))) };
            if response.is_err() && !started.load(std::sync::atomic::Ordering::Acquire) {
                let cleanup = CancellationToken::new();
                if let Ok(cleanup_guard) = self.binding.transaction(&cleanup).await {
                    let _ = self
                        .helper
                        .compare_set(
                            &self.key,
                            claim_revision.as_deref(),
                            Some(secret.expose()),
                            &cleanup,
                        )
                        .await;
                    let _ = cleanup_guard.finish();
                }
            }
            let response = response?;
            token.updated(&response, &self.auth, now_ms()?)?;
            let updated = token.serialize()?;
            let write_guard = self.binding.transaction(cancel).await?;
            if cancel.is_cancelled()
                || !current(&renewal)
                || write_guard.snapshot().source_revision != self.source_revision
                || token.account() != self.account
                || !token.current(now_ms()?)
            {
                return Err(ModelError::new("model_oauth_admission_changed"));
            }
            let (applied, written) = self
                .helper
                .compare_set_versioned(&self.key, claim_revision.as_deref(), Some(&updated), cancel)
                .await
                .map_err(|_| ModelError::new("model_oauth_commit_unknown"))?;
            if !applied {
                return Err(ModelError::new("model_credential_changed"));
            }
            renewal.observed = self.binding.account_source()?;
            let committed = self
                .helper
                .get_snapshot(&self.key, cancel)
                .await
                .map_err(|_| ModelError::new("model_oauth_commit_unknown"))?;
            if committed.revision.is_none()
                || committed.revision == claim_revision
                || committed.revision != written
            {
                return Err(ModelError::new("model_oauth_commit_unknown"));
            }
            let current_secret = committed
                .secret
                .ok_or(ModelError::new("model_credential_changed"))?;
            if Sha256::digest(current_secret.expose().as_bytes())
                != Sha256::digest(updated.as_bytes())
            {
                return Err(ModelError::new("model_credential_changed"));
            }
            let next = stamp(&current_secret, committed.revision.as_deref());
            // The directory and its display hints remain read-only.
            write_guard
                .finish()
                .map_err(|_| ModelError::new("model_oauth_commit_unknown"))?;
            let verify_guard = self.binding.transaction(cancel).await?;
            let actual = self
                .helper
                .get_snapshot(&self.key, cancel)
                .await
                .map_err(|_| ModelError::new("model_oauth_commit_unknown"))?;
            if actual
                .secret
                .as_ref()
                .is_none_or(|s| stamp(s, actual.revision.as_deref()) != next)
                || verify_guard.snapshot().source_revision != self.source_revision
            {
                return Err(ModelError::new("model_credential_changed"));
            }
            verify_guard
                .finish()
                .map_err(|_| ModelError::new("model_oauth_commit_unknown"))?;
            if cancel.is_cancelled() || !current(&renewal) {
                return Err(ModelError::new("model_oauth_admission_changed"));
            }
            receipt = Some(renewal);
            *expected = next;
        } else {
            guard
                .finish()
                .map_err(|_| ModelError::new("model_configuration_changed"))?;
        }
        self.binding.validate()?;
        if token.account() != self.account {
            return Err(ModelError::new("model_oauth_binding_changed"));
        }
        let account = token.account();
        if self.auth == "oauth_chatgpt" && account.is_none() {
            return Err(ModelError::new("model_oauth_account_required"));
        }
        Ok((Access {
            secret: token.access()?,
            account,
            account_header: provider(&self.auth)
                .and_then(|v| v["accountHeader"].as_str())
                .map(str::to_owned),
        }, receipt))
    }
}

pub(crate) fn endpoints(
    home: &Path,
    auth: &str,
    base: &str,
) -> Result<(String, reqwest::Url), ModelError> {
    let provider = provider(auth).ok_or(ModelError::new("native_model_auth_unsupported"))?;
    #[cfg(any(test, feature = "test-fixtures"))]
    {
        let file = home.join(".native-model-oauth-fixture.json");
        if file.is_file() {
            if !home.join(".native-cli-fixture").is_file() {
                return Err(ModelError::new("model_oauth_fixture_denied"));
            }
            let bytes =
                std::fs::read(file).map_err(|_| ModelError::new("model_oauth_fixture_denied"))?;
            let value = peer_protocol::decode_json_bounded(
                &bytes,
                peer_protocol::JsonLimits {
                    bytes: 4096,
                    nodes: 32,
                    depth: 4,
                    string_bytes: 4096,
                },
            )
            .map_err(|_| ModelError::new("model_oauth_fixture_denied"))?
            .value;
            let parse = |key: &str| -> Result<reqwest::Url, ModelError> {
                let url = reqwest::Url::parse(value[key].as_str().unwrap_or(""))
                    .map_err(|_| ModelError::new("model_oauth_fixture_denied"))?;
                if url.scheme() != "http"
                    || !url
                        .host_str()
                        .and_then(|s| s.parse::<std::net::IpAddr>().ok())
                        .is_some_and(|ip| ip.is_loopback())
                    || !url.username().is_empty()
                    || url.password().is_some()
                    || url.query().is_some()
                    || url.fragment().is_some()
                {
                    return Err(ModelError::new("model_oauth_fixture_denied"));
                }
                Ok(url)
            };
            return Ok((
                parse("modelBaseUrl")?
                    .to_string()
                    .trim_end_matches('/')
                    .into(),
                parse("tokenUrl")?,
            ));
        }
    }
    let _ = home;
    Ok((
        base.into(),
        reqwest::Url::parse(provider["tokenUrl"].as_str().unwrap())
            .map_err(|_| ModelError::new("model_oauth_endpoint_invalid"))?,
    ))
}

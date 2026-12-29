//! Manual PKCE or device login for an existing subscription. The Helper
//! conditionally replaces the same account. No directory writes.
use super::*;
use crate::model_config::crud::{self, EditCondition};

// A device grant has no ChatGPT workspace ID. Require both the old and
// newly fetched subject under the original registered issuer and client.
fn subject(token: &Token) -> Option<&str> {
    let registered = provider("oauth_grok")?;
    if token.text("provider") != Some("grok")
        || token.text("clientId") != registered["clientId"].as_str()
        || token.text("issuer") != registered["issuer"].as_str()
    {
        return None;
    }
    token
        .text("userId")
        .filter(|id| id.len() <= 512 && id.trim() == *id && !id.chars().any(char::is_control))
}

fn original(account: &Account, snapshot: &CredentialSnapshot) -> Result<Token, ModelError> {
    let missing = ModelError::new("model_oauth_account_required");
    let secret = snapshot
        .secret
        .as_ref()
        .filter(|_| snapshot.revision.is_some())
        .ok_or(missing)?;
    let token = Token::parse(secret.expose())?;
    token.validate_provider(&account.auth)?;
    let bound = match account.auth.as_str() {
        "oauth_chatgpt" => token
            .text("accountId")
            .is_some_and(|id| account.channel["oauthAccountId"] == id),
        "oauth_grok" => subject(&token).is_some(),
        _ => false,
    };
    if account.channel["oauthConfigured"] != true || !bound {
        return Err(ModelError::new("model_oauth_binding_changed"));
    }
    Ok(token)
}

pub async fn reauthorize_subscription(
    home: &Path,
    entry: &str,
    auth: &str,
    condition: EditCondition<'_>,
    cancel: &CancellationToken,
    current: impl Fn() -> bool + Sync,
    present: impl FnOnce(&peer_protocol::ModelAuthorizationPrompt) -> Result<(), ModelError>,
) -> Result<(), ModelError> {
    let changed = || ModelError::new("model_configuration_changed");
    let (view, source) = crud::edit_directory(home, condition.scope).map_err(|_| changed())?;
    if !current()
        || cancel.is_cancelled()
        || subscription::flow(auth).is_none()
        || condition.expected.is_empty()
        || view["conditions"][entry]["complete"] != condition.expected
        || !view["providers"].as_array().is_some_and(|rows| {
            rows.iter().any(|p| {
                p["id"] == entry && p["groupId"] == condition.group_id && p["authMethod"] == auth
            })
        })
    {
        return Err(changed());
    }
    let account = Account::load(home, condition.group_id)?;
    let guard = account.transaction(cancel).await?;
    if guard.snapshot().source_revision != source || account.auth != auth {
        return Err(changed());
    }
    let before = account.snapshot(cancel).await?;
    let previous = original(&account, &before)?;
    guard.finish().map_err(|_| changed())?;

    let next = acquire_token(home, &account.auth, cancel, |prompt| {
        if !current() || cancel.is_cancelled() {
            return Err(ModelError::new("CANCELLED"));
        }
        present(prompt)
    })
    .await?;
    finish(
        &account, &source, &before, &previous, &next, cancel, current,
    )
    .await
}

async fn finish(
    account: &Account,
    source: &str,
    before: &CredentialSnapshot,
    previous: &Token,
    next: &Token,
    cancel: &CancellationToken,
    current: impl Fn() -> bool,
) -> Result<(), ModelError> {
    next.validate_provider(&account.auth)?;
    next.ensure_ready()?;
    let same = match account.auth.as_str() {
        "oauth_chatgpt" => {
            previous.text("accountId").is_some()
                && previous.text("accountId") == next.text("accountId")
                && !previous
                    .text("userId")
                    .zip(next.text("userId"))
                    .is_some_and(|(a, b)| a != b)
        }
        "oauth_grok" => {
            let confirmed =
                subject(next).ok_or_else(|| ModelError::new("model_oauth_account_required"))?;
            subject(previous) == Some(confirmed)
        }
        _ => false,
    };
    if !same {
        return Err(ModelError::new("model_oauth_account_changed"));
    }
    if !next.current(now_ms()?) || next.text("refresh").is_none() {
        return Err(ModelError::new("model_oauth_token_invalid"));
    }
    let guard = account.transaction(cancel).await?;
    if guard.snapshot().source_revision != source || cancel.is_cancelled() || !current() {
        return Err(ModelError::new("model_oauth_admission_changed"));
    }
    account.replace_credential(before, next, cancel).await?;
    guard
        .finish()
        .map_err(|_| ModelError::new("model_oauth_commit_unknown"))?;
    if !current() || cancel.is_cancelled() {
        return Err(ModelError::new("model_oauth_commit_unknown"));
    }
    Ok(())
}

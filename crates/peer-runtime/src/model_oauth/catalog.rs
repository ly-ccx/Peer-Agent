//! ADR 28. Only the native owner contacts the fixed subscription origin.
//! No CLI installation, provider URL, custom headers or prompt material enter here.
use super::*;
use crate::manifest::contains_secret;
use peer_protocol::subscription_catalog::{Model, Response, Source};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    io::{Read, Write},
    path::PathBuf,
    sync::{Arc, LazyLock, Mutex, Weak},
    time::Instant,
};
use tokio::sync::OnceCell;
const COMPAT: &str = "0.177.1";
const BASE: &str = "https://chatgpt.com/backend-api/codex";
const LIMIT: usize = 4 * 1024 * 1024;
const DAY: u64 = 86_400_000;
type ResultOf<T> = Result<T, ModelError>;
type Flight = OnceCell<ResultOf<Response>>;
static FLIGHTS: LazyLock<Mutex<HashMap<String, Weak<Flight>>>> = LazyLock::new(Default::default);
type Backoff = (Instant, &'static str);
static RETRY: LazyLock<Mutex<HashMap<String, Backoff>>> = LazyLock::new(Default::default);

/// The default for *new* CLI channels is independent of discovery order.
pub fn default_model() -> &'static str {
    registry()["defaultSubscriptionModel"]
        .as_str()
        .expect("verified subscription default")
}

pub(super) fn safe_id(s: &str) -> bool {
    s.len() <= 128
        && s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-._:".contains(&c))
        && !s.contains("..")
        && !contains_secret(s)
}
fn label_ok(s: &str) -> bool {
    !s.trim().is_empty()
        && s.len() <= 160
        && s.chars()
            .all(|c| c.is_alphanumeric() || " -_.:()+/".contains(c))
        && !contains_secret(s)
}
fn valid(m: &Model) -> bool {
    safe_id(&m.id)
        && label_ok(&m.label)
        && m.reasoning_effort_values.len() <= 64
        && m.reasoning_effort_values.iter().all(|s| safe_id(s))
        && m.reasoning_default_effort
            .as_ref()
            .is_none_or(|s| m.reasoning_effort_values.contains(s))
        && [m.context_window, m.max_context_window]
            .into_iter()
            .flatten()
            .all(|v| (1..=100_000_000).contains(&v))
}
fn invalid() -> ModelError {
    ModelError::new("subscription_catalog_invalid")
}
#[derive(Deserialize)]
struct Directory {
    models: Vec<Row>,
}
#[derive(Deserialize)]
struct Row {
    slug: String,
    visibility: String,
    priority: Option<i64>,
    display_name: Option<String>,
    default_reasoning_level: Option<String>,
    supported_reasoning_levels: Option<Vec<Level>>,
    context_window: Option<u64>,
    max_context_window: Option<u64>,
    input_modalities: Option<Vec<String>>,
}
#[derive(Deserialize)]
struct Level {
    effort: String,
}
fn decode(bytes: &[u8]) -> ResultOf<Vec<Model>> {
    let mut data: Directory = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    if data.models.len() > 4096 {
        return Err(invalid());
    }
    data.models.sort_by_key(|m| m.priority.unwrap_or(i64::MAX));
    let mut seen = HashSet::new();
    let mut models = Vec::new();
    for row in data.models {
        if row.visibility != "list" || !seen.insert(row.slug.clone()) {
            continue;
        }
        let mut efforts = Vec::new();
        for l in row.supported_reasoning_levels.unwrap_or_default() {
            if !efforts.contains(&l.effort) {
                efforts.push(l.effort)
            }
            if efforts.len() > 64 {
                return Err(invalid());
            }
        }
        let m = Model {
            label: row
                .display_name
                .filter(|s| label_ok(s))
                .unwrap_or_else(|| row.slug.clone()),
            id: row.slug,
            supports_vision: row
                .input_modalities
                .unwrap_or_default()
                .iter()
                .any(|s| s == "image"),
            supports_reasoning: !efforts.is_empty(),
            reasoning_default_effort: row.default_reasoning_level.filter(|s| efforts.contains(s)),
            reasoning_effort_values: efforts,
            context_window: row.context_window,
            max_context_window: row.max_context_window,
        };
        if !valid(&m) {
            return Err(invalid());
        }
        models.push(m);
    }
    Ok(models)
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Snapshot {
    version: u8,
    partition: String,
    source: Source,
    etag: Option<String>,
    fetched_at: u64,
    models: Vec<Model>,
}
fn digest(s: &str) -> String {
    format!("{:x}", Sha256::digest(s.as_bytes()))
}
fn file(home: &Path, id: &str) -> PathBuf {
    home.join(format!("subscription-models-v1-{}.json", digest(id)))
}
pub fn clear(home: &Path, id: &str) {
    let _ = std::fs::remove_file(file(home, id));
}
async fn partition(o: &ModelOAuth) -> String {
    digest(&format!(
        "v1/{BASE}/{COMPAT}/{}/{}/{}",
        o.binding.channel_id(),
        o.account.as_deref().unwrap_or_default(),
        o.state.lock().await
    ))
}
fn etag_ok(s: &str) -> bool {
    s.len() <= 256 && s.is_ascii() && !s.chars().any(char::is_control) && !contains_secret(s)
}
fn read(path: &Path, key: &str) -> Option<Snapshot> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > LIMIT as u64 {
        return None;
    }
    let mut bytes = vec![];
    std::fs::File::open(path)
        .ok()?
        .take((LIMIT + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > LIMIT {
        return None;
    }
    let s: Snapshot = serde_json::from_slice(&bytes).ok()?;
    (s.version == 1
        && s.source == Source::Remote
        && s.partition == key
        && s.fetched_at <= now_ms().ok()?
        && s.etag.as_deref().is_none_or(etag_ok)
        && s.models.len() <= 4096
        && s.models.iter().all(valid))
    .then_some(s)
}
fn write(path: &Path, s: &Snapshot) -> ResultOf<()> {
    let bytes = serde_json::to_vec(s).map_err(|_| invalid())?;
    if bytes.len() > LIMIT {
        return Err(invalid());
    }
    let fault = |_| ModelError::new("subscription_cache_write_failed");
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().unwrap()).map_err(fault)?;
    temp.write_all(&bytes).map_err(fault)?;
    temp.as_file().sync_all().map_err(fault)?;
    temp.persist(path).map_err(|e| fault(e.error))?;
    Ok(())
}
pub(crate) async fn cached_model(home: &Path, o: &ModelOAuth, id: &str) -> Option<Model> {
    read(&file(home, o.binding.channel_id()), &partition(o).await)?
        .models
        .into_iter()
        .find(|m| m.id == id)
}
fn response(s: &Snapshot, source: Source, error: Option<&'static str>) -> Response {
    Response {
        success: true,
        models: s.models.iter().map(|m| json!(m)).collect(),
        source,
        fetched_at: Some(s.fetched_at),
        stale: error.is_some(),
        error,
    }
}
fn fallback(old: Option<&Snapshot>, code: &'static str) -> ResultOf<Response> {
    if let Some(s) = old {
        return Ok(response(s, Source::Cache, Some(code)));
    }
    if code != "subscription_offline" {
        return Err(ModelError::new(code));
    }
    Ok(Response {
        success: true,
        models: registry()["subscriptionCatalog"]
            .as_array()
            .unwrap()
            .clone(),
        source: Source::Builtin,
        fetched_at: None,
        stale: true,
        error: Some(code),
    })
}

pub async fn list(
    home: &Path,
    id: &str,
    force: bool,
    cancel: &CancellationToken,
) -> ResultOf<Response> {
    if id.is_empty()
        || id.len() > 200
        || id.contains("..")
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
    {
        return Err(invalid());
    }
    let config = crate::model_config::read_binding(&home.join("llm-providers.json"))?;
    let channel = config["channels"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|c| {
            c["id"] == id && c["authMethod"] == "oauth_chatgpt" && c["oauthConfigured"] == true
        })
        .ok_or(ModelError::new("subscription_login_required"))?;
    if crate::model_config::account_auth(channel)? != "oauth_chatgpt" {
        return Err(invalid());
    }
    let binding = ModelBinding::for_catalog(home, channel);
    let o = ModelOAuth::load(
        home,
        &format!("model/{id}/oauth-tokens"),
        "oauth_chatgpt",
        binding,
        cancel,
    )
    .await?;
    if o.account.is_none()
        || channel["oauthAccountId"]
            .as_str()
            .is_some_and(|id| Some(id) != o.account.as_deref())
    {
        return Err(ModelError::new("model_oauth_binding_changed"));
    }
    discover(home, &o, force, cancel).await
}

pub(super) async fn discover(
    home: &Path,
    o: &ModelOAuth,
    force: bool,
    cancel: &CancellationToken,
) -> ResultOf<Response> {
    let part = partition(o).await;
    let path = file(home, o.binding.channel_id());
    let key = digest(&format!("{}:{part}", path.display()));
    let old = read(&path, &part);
    if let Some(until) = RETRY.lock().unwrap().get(&key).map(|(t, _)| *t)
        && until > Instant::now()
        && let Some(s) = &old
    {
        return Ok(response(s, Source::Cache, Some("subscription_backoff")));
    }
    if !force
        && let Some(s) = &old
        && now_ms()?.saturating_sub(s.fetched_at) < DAY
    {
        return Ok(response(s, Source::Cache, None));
    }
    let flight = {
        let mut map = FLIGHTS.lock().unwrap();
        map.retain(|_, v| v.strong_count() > 0);
        let cell = map.get(&key).and_then(Weak::upgrade).unwrap_or_default();
        map.insert(key.clone(), Arc::downgrade(&cell));
        cell
    };
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(ModelError::new("CANCELLED")),
        result = flight.get_or_init(|| refresh(home, o, &path, &key, old, cancel)) => result.clone(),
    }
}

// The config transaction and Vault revision must still match when publishing.
// Never hold the transaction across a catalog HTTP request.
async fn fence(
    o: &ModelOAuth,
    cancel: &CancellationToken,
) -> ResultOf<peer_store::ModelConfigTransaction> {
    let expected = o.state.lock().await;
    let guard = o.binding.transaction(cancel).await?;
    let fail = |_| ModelError::new("model_credential_unavailable");
    let (secret, revision) = if o.cas {
        let snapshot = o.helper.get_snapshot(&o.key, cancel).await.map_err(fail)?;
        (snapshot.secret, snapshot.revision)
    } else {
        (o.helper.get(&o.key, cancel).await.map_err(fail)?, None)
    };
    if secret
        .as_ref()
        .is_none_or(|s| stamp(s, revision.as_deref()) != *expected)
    {
        return Err(ModelError::new("model_credential_changed"));
    }
    Ok(guard)
}
async fn refresh(
    home: &Path,
    o: &ModelOAuth,
    path: &Path,
    key: &str,
    mut old: Option<Snapshot>,
    cancel: &CancellationToken,
) -> ResultOf<Response> {
    {
        let mut map = RETRY.lock().unwrap();
        map.retain(|_, (until, _)| *until > Instant::now());
        if let Some((_, reason)) = map.get(key) {
            return fallback(
                old.as_ref(),
                if *reason == "subscription_offline" {
                    reason
                } else {
                    "subscription_backoff"
                },
            );
        }
    }
    let base = endpoints(home, "oauth_chatgpt", BASE)?.0;
    let url = reqwest::Url::parse(&format!("{base}/models?client_version={COMPAT}"))
        .map_err(|_| invalid())?;
    for force in [false, true] {
        let access = o.access_inner(cancel, force).await?;
        let request = get(
            o,
            &url,
            access,
            old.as_ref().and_then(|s| s.etag.as_deref()),
            cancel,
        );
        let result = tokio::time::timeout(Duration::from_secs(15), request)
            .await
            .unwrap_or_else(|_| Err(ModelError::new("subscription_offline")));
        if !force && matches!(&result,Err(e) if e.code=="subscription_login_required") {
            let guard = fence(o, cancel).await?;
            clear(home, o.binding.channel_id());
            guard.finish().map_err(|_| invalid())?;
            old = None;
            continue;
        }
        let part = partition(o).await;
        let guard = fence(o, cancel).await?;
        let output = match result {
            Ok(page) => {
                let (models, etag) = match page {
                    Some(page) => page,
                    None => {
                        let s = old.take().ok_or(invalid())?;
                        (s.models, s.etag)
                    }
                };
                let s = Snapshot {
                    version: 1,
                    partition: part,
                    source: Source::Remote,
                    models,
                    etag,
                    fetched_at: now_ms()?,
                };
                write(path, &s)?;
                Ok(response(&s, Source::Remote, None))
            }
            Err(e)
                if matches!(
                    e.code,
                    "subscription_offline"
                        | "subscription_rate_limited"
                        | "subscription_unavailable"
                ) =>
            {
                RETRY.lock().unwrap().insert(
                    key.to_owned(),
                    (Instant::now() + Duration::from_secs(30), e.code),
                );
                fallback(old.as_ref(), e.code)
            }
            Err(e) => {
                if matches!(
                    e.code,
                    "subscription_login_required" | "subscription_forbidden"
                ) {
                    clear(home, o.binding.channel_id())
                }
                Err(e)
            }
        };
        guard.finish().map_err(|_| invalid())?;
        return output;
    }
    Err(ModelError::new("subscription_login_required"))
}
async fn get(
    o: &ModelOAuth,
    url: &reqwest::Url,
    access: Access,
    etag: Option<&str>,
    cancel: &CancellationToken,
) -> ResultOf<Option<(Vec<Model>, Option<String>)>> {
    let offline = || ModelError::new("subscription_offline");
    let client = o
        .network
        .prepare(url, cancel)
        .await
        .map_err(|e| ModelError::new(e.0))?
        .builder
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(12))
        .build()
        .map_err(|_| invalid())?;
    let mut request = client
        .get(url.clone())
        .bearer_auth(access.secret.expose())
        .header("chatgpt-account-id", access.account.ok_or(invalid())?)
        .header("accept", "application/json")
        .header(
            "user-agent",
            concat!("PeerAgent/", env!("CARGO_PKG_VERSION")),
        );
    if let Some(tag) = etag {
        request = request.header("if-none-match", tag)
    }
    let mut res = request.send().await.map_err(|e| {
        if e.is_connect() || e.is_timeout() {
            offline()
        } else {
            invalid()
        }
    })?;
    match res.status().as_u16() {
        200 => {}
        304 if etag.is_some() => return Ok(None),
        401 => return Err(ModelError::new("subscription_login_required")),
        403 => return Err(ModelError::new("subscription_forbidden")),
        429 => return Err(ModelError::new("subscription_rate_limited")),
        300..=399 => return Err(ModelError::new("subscription_redirect_denied")),
        500..=599 => return Err(ModelError::new("subscription_unavailable")),
        _ => return Err(invalid()),
    }
    let tag = res
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .filter(|s| etag_ok(s))
        .map(str::to_owned);
    let mut bytes = vec![];
    while let Some(chunk) = res.chunk().await.map_err(|_| offline())? {
        if bytes.len() + chunk.len() > LIMIT {
            return Err(invalid());
        }
        bytes.extend_from_slice(&chunk)
    }
    Ok(Some((decode(&bytes)?, tag)))
}

#[cfg(test)]
mod tests;

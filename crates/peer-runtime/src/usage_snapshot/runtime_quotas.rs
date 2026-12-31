//! Read-only subscription quotas for local execution engines.
//! Tokens stay in memory for the request and never enter the snapshot.

use super::cache::Cache;
use crate::{CancellationToken, subscription_quota::SubscriptionQuotaSnapshot};
mod scope;
use scope::QuotaScope;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::LazyLock,
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command};
use zeroize::Zeroizing;

use std::sync::atomic::{AtomicU64, Ordering};
static ACCOUNT_EPOCH: AtomicU64 = AtomicU64::new(0);
pub fn invalidate_runtime_quotas() {
    ACCOUNT_EPOCH.fetch_add(1, Ordering::AcqRel);
}
static CACHE: LazyLock<Cache<QuotaScope, Vec<Value>>> = LazyLock::new(Cache::new);

pub(super) async fn collect(
    home: &Path,
    force: bool,
    cancel: &CancellationToken,
) -> Result<(Vec<Value>, bool), &'static str> {
    let scope = QuotaScope::read(home).await?;
    let cancel = cancel.clone();
    let probe = scope.clone();
    let (cards, refreshing) = CACHE
        .read(
            scope.clone(),
            force,
            true,
            None,
            move |previous| async move {
                let cards = retain_stale(previous.as_deref(), gather(&probe, &cancel).await);
                (cards, Duration::from_secs(45))
            },
        )
        .await?;
    // A late result cannot revive a removed engine or cross an account change.
    if scope != QuotaScope::read(home).await?
        || ACCOUNT_EPOCH.load(Ordering::Acquire) != scope.epoch
    {
        return Err("account_changed");
    }
    Ok(((*cards).clone(), refreshing))
}

async fn gather(scope: &QuotaScope, cancel: &CancellationToken) -> Vec<Value> {
    async fn eligible(
        enabled: bool,
        probe: impl std::future::Future<Output = Option<Value>>,
    ) -> Option<Value> {
        if enabled { probe.await } else { None }
    }
    let engines = &scope.engines;
    let (codex, claude, cursor, antigravity) = tokio::join!(
        eligible(engines.contains("codex"), codex_card(cancel)),
        eligible(engines.contains("claude_code"), claude_card(cancel)),
        eligible(engines.contains("cursor"), cursor_card(cancel)),
        eligible(engines.contains("antigravity"), antigravity_card(cancel)),
    );
    [codex, claude, cursor, antigravity]
        .into_iter()
        .flatten()
        .collect()
}

fn retain_stale(previous: Option<&Vec<Value>>, mut current: Vec<Value>) -> Vec<Value> {
    let Some(previous) = previous else {
        return current;
    };
    for card in &mut current {
        let failed = card["freshness"] == "unavailable"
            && matches!(
                card["refreshFailure"].as_str(),
                Some("auth_expired" | "timeout" | "network_error")
            );
        if !failed {
            continue;
        }
        let Some(prior) = previous.iter().find(|prior| {
            prior["channelId"] == card["channelId"] && prior["freshness"] != "unavailable"
        }) else {
            continue;
        };
        let reason = card["refreshFailure"].clone();
        *card = prior.clone();
        card["freshness"] = json!("stale");
        card["refreshFailure"] = reason;
    }
    current
}

fn user_home() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)
}

fn unavailable(channel: &str, reason: &str) -> Value {
    crate::quota_projection::channel_card(
        channel,
        "runtime",
        None,
        "unavailable",
        Some(reason.to_owned()),
        None,
        Vec::new(),
        Vec::new(),
        Vec::new(),
    )
}

fn fresh_card(
    channel: &str,
    plan: Option<String>,
    account: Option<String>,
    windows: Vec<Value>,
) -> Value {
    crate::quota_projection::channel_card(
        channel,
        "runtime",
        plan,
        "fresh",
        None,
        account,
        windows,
        Vec::new(),
        Vec::new(),
    )
}

fn subscription_window(window: &SubscriptionQuotaSnapshot) -> Value {
    let kind = crate::quota_projection::static_kind(&window.kind);
    crate::quota_projection::window_value(crate::quota_projection::WindowDraft {
        id: window.id.clone(),
        kind,
        label: None,
        used_percent: window.available.then_some(f64::from(window.used_percent)),
        remaining_percent: None,
        resets_at: window.resets_at.clone(),
        available: window.available,
        unit: Some("percent".into()),
        used: None,
        limit: None,
        remaining: None,
    })
}

async fn bounded<T>(
    seconds: u64,
    cancel: &CancellationToken,
    work: impl std::future::Future<Output = T>,
) -> Result<T, &'static str> {
    tokio::select! {
        value = tokio::time::timeout(Duration::from_secs(seconds), work) => value.map_err(|_| "timeout"),
        _ = cancel.cancelled() => Err("CANCELLED"),
    }
}

fn read_limited(path: &Path, limit: usize) -> Option<Vec<u8>> {
    let file = std::fs::File::open(path).ok()?;
    let mut reader = std::io::Read::take(file, limit as u64 + 1);
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut reader, &mut bytes).ok()?;
    (bytes.len() <= limit).then_some(bytes)
}

fn json_text<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| {
        value
            .pointer(key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
    })
}

async fn codex_card(cancel: &CancellationToken) -> Option<Value> {
    let root = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| user_home().map(|path| path.join(".codex")))?;
    if !root.is_dir() {
        return None;
    }
    let Some(session) = codex_session(&root.join("auth.json")) else {
        return Some(unavailable("codex", "not_logged_in"));
    };
    let account = session.account.clone();
    let result = bounded(5, cancel, codex_usage(&session, cancel)).await;
    drop(session);
    Some(match result {
        Ok(Ok(mut card)) => {
            if let Some(account) = account
                && let Some(fields) = card.as_object_mut()
            {
                fields.insert("accountKey".into(), json!(account));
            }
            card
        }
        Ok(Err(reason)) | Err(reason) => unavailable("codex", reason),
    })
}

struct CodexSession {
    access: Zeroizing<String>,
    account: Option<String>,
}

fn codex_session(path: &Path) -> Option<CodexSession> {
    let bytes = read_limited(path, 64 * 1024)?;
    let value = crate::subscription_quota::decode_bounded_json(&bytes)?;
    let access = json_text(&value, &["/tokens/access_token", "/access_token"])?;
    let account = json_text(&value, &["/tokens/account_id", "/account_id"]).map(str::to_owned);
    Some(CodexSession {
        access: Zeroizing::new(access.to_owned()),
        account,
    })
}

async fn codex_usage(
    session: &CodexSession,
    cancel: &CancellationToken,
) -> Result<Value, &'static str> {
    let mut headers = vec![
        ("Accept".into(), "application/json".into()),
        ("User-Agent".into(), "PeerAgent/1.0".into()),
        (
            "Authorization".into(),
            format!("Bearer {}", session.access.as_str()),
        ),
    ];
    if let Some(account) = session.account.as_deref() {
        headers.push(("ChatGPT-Account-ID".into(), account.to_owned()));
    }
    let bytes = super::transport::request(
        reqwest::Method::GET,
        "https://chatgpt.com/backend-api/wham/usage",
        &headers,
        None,
        cancel,
    )
    .await?;
    let payload =
        crate::subscription_quota::decode_bounded_json(&bytes).ok_or("invalid_vendor_response")?;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let facts = crate::subscription_quota::chatgpt_facts_from_payload("codex", &payload, now)?;
    let plan = facts
        .windows
        .iter()
        .find_map(|window| window.plan_label.clone());
    let mut card = fresh_card(
        "codex",
        plan,
        None,
        facts.windows.iter().map(subscription_window).collect(),
    );
    if let Some(credits) = facts.credits {
        crate::quota_projection::copy_credits(&mut card, &credits);
    }
    Ok(card)
}

async fn claude_card(cancel: &CancellationToken) -> Option<Value> {
    let root = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| user_home().map(|path| path.join(".claude")))?;
    if !root.is_dir() && which("claude").is_none() {
        return None;
    }
    let Some(session) = claude_session(&root).await else {
        return Some(unavailable("claude-code", "not_logged_in"));
    };
    if session.expired {
        return Some(unavailable("claude-code", "auth_expired"));
    }
    let result = bounded(5, cancel, claude_usage(&session, cancel)).await;
    drop(session);
    Some(match result {
        Ok(Ok(card)) => card,
        Ok(Err(reason)) | Err(reason) => unavailable("claude-code", reason),
    })
}

struct ClaudeSession {
    access: Zeroizing<String>,
    plan: Option<String>,
    expired: bool,
}

async fn claude_session(root: &Path) -> Option<ClaudeSession> {
    if let Some(bytes) = read_limited(&root.join(".credentials.json"), 64 * 1024) {
        return claude_from_json(&bytes);
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(secret) = keychain("Claude Code-credentials", None).await {
            return claude_from_json(secret.as_bytes());
        }
    }
    None
}

fn claude_from_json(bytes: &[u8]) -> Option<ClaudeSession> {
    let value = crate::subscription_quota::decode_bounded_json(bytes)?;
    let access = json_text(
        &value,
        &[
            "/claudeAiOauth/accessToken",
            "/claudeAiOauth/access_token",
            "/accessToken",
            "/access_token",
        ],
    )?;
    let expires = value
        .pointer("/claudeAiOauth/expiresAt")
        .or_else(|| value.pointer("/expiresAt"))
        .and_then(Value::as_i64);
    let expired = expires.is_some_and(|at| {
        let millis = time::OffsetDateTime::now_utc()
            .unix_timestamp()
            .saturating_mul(1000);
        at < millis
    });
    let plan = json_text(
        &value,
        &[
            "/claudeAiOauth/subscriptionType",
            "/subscriptionType",
            "/subscription_type",
        ],
    )
    .and_then(crate::quota_projection::plan_tier);
    Some(ClaudeSession {
        access: Zeroizing::new(access.to_owned()),
        plan,
        expired,
    })
}

async fn claude_usage(
    session: &ClaudeSession,
    cancel: &CancellationToken,
) -> Result<Value, &'static str> {
    let headers = [
        ("Accept".into(), "application/json".into()),
        ("anthropic-beta".into(), "oauth-2025-04-20".into()),
        (
            "Authorization".into(),
            format!("Bearer {}", session.access.as_str()),
        ),
    ];
    let bytes = super::transport::request(
        reqwest::Method::GET,
        "https://api.anthropic.com/api/oauth/usage",
        &headers,
        None,
        cancel,
    )
    .await?;
    let payload =
        crate::subscription_quota::decode_bounded_json(&bytes).ok_or("invalid_vendor_response")?;
    let windows = claude_windows(&payload);
    if windows.is_empty() {
        return Err("invalid_vendor_response");
    }
    let plan = session.plan.clone().or_else(|| claude_plan(&payload));
    Ok(fresh_card("claude-code", plan, None, windows))
}

fn claude_plan(payload: &Value) -> Option<String> {
    json_text(
        payload,
        &[
            "/subscriptionType",
            "/subscription_type",
            "/claudeAiOauth/subscriptionType",
        ],
    )
    .and_then(crate::quota_projection::plan_tier)
}

pub(super) fn claude_windows(payload: &Value) -> Vec<Value> {
    [
        ("five_hour", "5h", "rolling_5h", None),
        ("seven_day", "weekly", "weekly", None),
        ("seven_day_opus", "opus", "model_pool", Some("Opus")),
        ("seven_day_sonnet", "sonnet", "model_pool", Some("Sonnet")),
    ]
    .into_iter()
    .filter_map(|(key, id, kind, label)| claude_bucket(payload, key, id, kind, label))
    .collect()
}

fn claude_bucket(
    payload: &Value,
    key: &str,
    id: &str,
    kind: &'static str,
    label: Option<&str>,
) -> Option<Value> {
    let row = payload.get(key).filter(|value| !value.is_null())?;
    let used = crate::quota_projection::percent_value(row.get("utilization")?)?;
    let reset = row
        .get("resets_at")
        .or_else(|| row.get("resetsAt"))
        .and_then(reset_value);
    Some(crate::quota_projection::window_value(
        crate::quota_projection::WindowDraft {
            id: id.to_owned(),
            kind,
            label: label.map(str::to_owned),
            used_percent: Some(used),
            remaining_percent: None,
            resets_at: reset,
            available: true,
            unit: Some("percent".into()),
            used: None,
            limit: None,
            remaining: None,
        },
    ))
}

async fn cursor_card(cancel: &CancellationToken) -> Option<Value> {
    if cursor_roots().is_empty() && which("cursor-agent").is_none() {
        return None;
    }
    let Some(token) = cursor_token().await else {
        return Some(unavailable("cursor", "not_logged_in"));
    };
    let result = bounded(5, cancel, cursor_usage(&token, cancel)).await;
    drop(token);
    Some(match result {
        Ok(Ok(card)) => card,
        Ok(Err(reason)) | Err(reason) => unavailable("cursor", reason),
    })
}

async fn cursor_token() -> Option<Zeroizing<String>> {
    #[cfg(target_os = "macos")]
    if let Some(secret) = keychain("cursor-access-token", Some("cursor-user")).await
        && looks_like_token(secret.as_str())
    {
        return Some(secret);
    }
    let db = cursor_database()?;
    let stored =
        tokio::task::spawn_blocking(move || read_cursor_item(&db, "cursorAuth/accessToken"))
            .await
            .ok()
            .flatten()?;
    if looks_like_token(&stored) {
        return Some(Zeroizing::new(stored));
    }
    if !stored.starts_with("cursor-safe-storage:") {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        let password = keychain("Cursor Safe Storage", Some("Cursor Key")).await?;
        decrypt_cursor_safe_storage(password.as_bytes(), stored.as_bytes())
            .filter(|token| looks_like_token(token))
            .map(Zeroizing::new)
    }
    #[cfg(not(target_os = "macos"))]
    {
        drop(stored);
        None
    }
}

fn looks_like_token(value: &str) -> bool {
    let value = value.trim();
    (8..8_192).contains(&value.len())
        && !value.chars().any(char::is_control)
        && (value.starts_with("eyJ") || value.contains('.'))
}

fn cursor_roots() -> Vec<PathBuf> {
    let Some(home) = user_home() else {
        return Vec::new();
    };
    let mut roots = vec![home.join(".cursor")];
    if cfg!(target_os = "macos") {
        roots.push(home.join("Library/Application Support/Cursor"));
    } else if cfg!(windows) {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            roots.push(PathBuf::from(appdata).join("Cursor"));
        }
    } else {
        roots.push(home.join(".config/Cursor"));
    }
    roots.into_iter().filter(|path| path.is_dir()).collect()
}

fn cursor_database() -> Option<PathBuf> {
    cursor_roots().into_iter().find_map(|root| {
        let path = root.join("User/globalStorage/state.vscdb");
        path.is_file().then_some(path)
    })
}

fn read_cursor_item(path: &Path, key: &str) -> Option<String> {
    let uri = format!(
        "file:{}?immutable=1",
        percent_encoding::utf8_percent_encode(
            &path.to_string_lossy(),
            percent_encoding::NON_ALPHANUMERIC
        )
    );
    let connection = rusqlite::Connection::open_with_flags(
        &uri,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
            | rusqlite::OpenFlags::SQLITE_OPEN_URI
            | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    connection.busy_timeout(Duration::from_millis(200)).ok()?;
    let mut statement = connection
        .prepare("SELECT value FROM ItemTable WHERE key = ?1")
        .ok()?;
    let value: String = statement.query_row([key], |row| row.get(0)).ok()?;
    (value.len() <= 16 * 1024).then_some(value)
}

async fn cursor_usage(token: &str, cancel: &CancellationToken) -> Result<Value, &'static str> {
    let cookie = format!(
        "WorkosCursorSessionToken={}",
        percent_encoding::utf8_percent_encode(
            &format!("::{token}"),
            percent_encoding::NON_ALPHANUMERIC
        )
    );
    let headers = [
        ("Accept".into(), "application/json".into()),
        ("Cookie".into(), cookie),
    ];
    let bytes = super::transport::request(
        reqwest::Method::GET,
        "https://cursor.com/api/usage-summary",
        &headers,
        None,
        cancel,
    )
    .await?;
    let payload =
        crate::subscription_quota::decode_bounded_json(&bytes).ok_or("invalid_vendor_response")?;
    let windows = cursor_windows(&payload);
    if windows.is_empty() {
        return Err("invalid_vendor_response");
    }
    Ok(fresh_card(
        "cursor",
        payload
            .get("membershipType")
            .and_then(Value::as_str)
            .and_then(crate::quota_projection::plan_tier),
        None,
        windows,
    ))
}

pub(super) fn cursor_windows(payload: &Value) -> Vec<Value> {
    let plan = payload
        .get("individualUsage")
        .and_then(|value| value.get("plan"))
        .unwrap_or(payload);
    let reset = payload.get("billingCycleEnd").and_then(reset_value);
    [
        ("autoPercentUsed", "cursor_models", "Cursor Models", false),
        ("apiPercentUsed", "other_models", "Other Models", false),
        ("totalPercentUsed", "30d", "30 天", true),
    ]
    .into_iter()
    .filter_map(|(key, id, label, with_reset)| {
        let used = crate::quota_projection::percent_value(plan.get(key)?)?;
        let kind = if id == "30d" { "monthly" } else { "model_pool" };
        Some(crate::quota_projection::window_value(
            crate::quota_projection::WindowDraft {
                id: id.to_owned(),
                kind,
                label: Some(label.to_owned()),
                used_percent: Some(used),
                remaining_percent: None,
                resets_at: with_reset.then(|| reset.clone()).flatten(),
                available: true,
                unit: Some("percent".into()),
                used: None,
                limit: None,
                remaining: None,
            },
        ))
    })
    .collect()
}

/// `agy usage --json` sometimes takes 6–10s. This wait stays on the antigravity
/// branch of the parallel join and still returns when the caller cancels.
const ANTIGRAVITY_PROBE_TIMEOUT: Duration = Duration::from_secs(15);

async fn antigravity_card(cancel: &CancellationToken) -> Option<Value> {
    let binary = agy_binary()?;
    let result = bounded(
        ANTIGRAVITY_PROBE_TIMEOUT.as_secs(),
        cancel,
        antigravity_usage(&binary, cancel),
    )
    .await;
    Some(match result {
        Ok(Ok(card)) => card,
        Ok(Err(reason)) | Err(reason) => unavailable("antigravity", reason),
    })
}

fn agy_binary() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(path) = std::env::var_os("PATH") {
        candidates.extend(std::env::split_paths(&path).map(|dir| dir.join("agy")));
    }
    if let Some(home) = user_home() {
        candidates.push(home.join(".local/bin/agy"));
    }
    candidates.push(PathBuf::from("/opt/homebrew/bin/agy"));
    candidates.push(PathBuf::from("/usr/local/bin/agy"));
    candidates.into_iter().find(|path| path.is_file())
}

async fn antigravity_usage(
    binary: &Path,
    cancel: &CancellationToken,
) -> Result<Value, &'static str> {
    let mut child = Command::new(binary)
        .arg("usage")
        .arg("--json")
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|_| "runtime_unavailable")?;
    let mut stdout = child.stdout.take().ok_or("runtime_unavailable")?;
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        if cancel.is_cancelled() {
            return Err("CANCELLED");
        }
        let read = stdout
            .read(&mut chunk)
            .await
            .map_err(|_| "runtime_unavailable")?;
        if read == 0 {
            break;
        }
        if bytes.len().saturating_add(read) > 256 * 1024 {
            return Err("invalid_vendor_response");
        }
        bytes.extend_from_slice(&chunk[..read]);
    }
    let status = child.wait().await.map_err(|_| "runtime_unavailable")?;
    if !status.success() {
        return Err("runtime_unavailable");
    }
    let payload =
        crate::subscription_quota::decode_bounded_json(&bytes).ok_or("invalid_vendor_response")?;
    if payload.get("status").and_then(Value::as_str) == Some("SUCCESS")
        || payload.get("groups").is_some()
        || payload.pointer("/command/data/groups").is_some()
    {
        let windows = antigravity_windows(&payload);
        if windows.is_empty() {
            return Err("invalid_vendor_response");
        }
        return Ok(fresh_card("antigravity", None, None, windows));
    }
    Err("runtime_unavailable")
}

pub(super) fn antigravity_windows(payload: &Value) -> Vec<Value> {
    let groups = payload
        .pointer("/command/data/groups")
        .or_else(|| payload.get("groups"))
        .and_then(Value::as_array);
    let Some(groups) = groups else {
        return Vec::new();
    };
    groups
        .iter()
        .filter_map(|group| group.get("buckets").and_then(Value::as_array))
        .flatten()
        .filter_map(antigravity_bucket)
        .collect()
}

fn antigravity_bucket(bucket: &Value) -> Option<Value> {
    let raw = bucket.get("id").and_then(Value::as_str).unwrap_or("");
    let (id, kind, label) = match raw {
        "gemini-weekly" | "gemini_weekly" => ("gemini_weekly", "weekly", "Gemini 周"),
        "gemini-5h" | "gemini_5h" => ("gemini_5h", "rolling_5h", "Gemini 5h"),
        "3p-weekly" | "claude-gpt-weekly" | "claude_gpt_weekly" => {
            ("claude_gpt_weekly", "weekly", "Claude/GPT 周")
        }
        "3p-5h" | "claude-gpt-5h" | "claude_gpt_5h" => {
            ("claude_gpt_5h", "rolling_5h", "Claude/GPT 5h")
        }
        _ => return None,
    };
    let fraction = bucket
        .get("remaining_fraction")
        .or_else(|| bucket.get("remainingFraction"))
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite() && *value >= 0.0)?;
    let remaining = if fraction <= 1.0 {
        fraction * 100.0
    } else {
        fraction
    };
    let reset = ["reset_time", "resetTime", "resets_at", "resetsAt", "reset"]
        .into_iter()
        .find_map(|key| bucket.get(key).and_then(reset_value));
    Some(crate::quota_projection::window_value(
        crate::quota_projection::WindowDraft {
            id: id.to_owned(),
            kind,
            label: Some(label.to_owned()),
            used_percent: None,
            remaining_percent: Some(remaining),
            resets_at: reset,
            available: true,
            unit: Some("percent".into()),
            used: None,
            limit: None,
            remaining: None,
        },
    ))
}

fn reset_value(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => crate::subscription_quota::normalized_reset(text),
        Value::Number(number) => crate::subscription_quota::normalized_reset(&number.to_string()),
        _ => None,
    }
}

fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

#[cfg(target_os = "macos")]
async fn keychain(service: &str, account: Option<&str>) -> Option<Zeroizing<String>> {
    let mut command = Command::new("/usr/bin/security");
    command.arg("find-generic-password").arg("-s").arg(service);
    if let Some(account) = account {
        command.arg("-a").arg(account);
    }
    command
        .arg("-w")
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped());
    let output = tokio::time::timeout(Duration::from_secs(2), command.output())
        .await
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.len() > 16 * 1024 {
        return None;
    }
    Some(Zeroizing::new(trimmed.to_owned()))
}

#[cfg(any(target_os = "macos", test))]
fn hmac_sha1(key: &[u8], data: &[u8]) -> [u8; 20] {
    use sha1::{Digest, Sha1};
    const BLOCK: usize = 64;
    let mut key_block = [0u8; BLOCK];
    if key.len() > BLOCK {
        key_block[..20].copy_from_slice(&Sha1::digest(key));
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let mut inner_key = [0x36u8; BLOCK];
    let mut outer_key = [0x5cu8; BLOCK];
    for index in 0..BLOCK {
        inner_key[index] ^= key_block[index];
        outer_key[index] ^= key_block[index];
    }
    let mut inner = Sha1::new();
    inner.update(inner_key);
    inner.update(data);
    let inner = inner.finalize();
    let mut outer = Sha1::new();
    outer.update(outer_key);
    outer.update(inner);
    outer.finalize().into()
}

#[cfg(any(target_os = "macos", test))]
fn pbkdf2_hmac_sha1(password: &[u8], salt: &[u8], iterations: u32, out: &mut [u8]) {
    let mut block_index = 1u32;
    let mut offset = 0;
    while offset < out.len() {
        let mut material = Vec::with_capacity(salt.len() + 4);
        material.extend_from_slice(salt);
        material.extend_from_slice(&block_index.to_be_bytes());
        let mut block = hmac_sha1(password, &material);
        let mut mixed = block;
        for _ in 1..iterations {
            block = hmac_sha1(password, &block);
            for (left, right) in mixed.iter_mut().zip(block) {
                *left ^= right;
            }
        }
        let take = (out.len() - offset).min(mixed.len());
        out[offset..offset + take].copy_from_slice(&mixed[..take]);
        offset += take;
        block_index += 1;
    }
}

#[cfg(any(target_os = "macos", test))]
pub(super) fn decrypt_cursor_safe_storage(password: &[u8], stored: &[u8]) -> Option<String> {
    let encoded = stored
        .strip_prefix(b"cursor-safe-storage:v1:")
        .unwrap_or(stored);
    let blob = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, encoded).ok()?;
    let payload = blob.strip_prefix(b"v10")?;
    let mut key = [0u8; 16];
    pbkdf2_hmac_sha1(password, b"saltysalt", 1003, &mut key);
    let mut buffer = payload.to_vec();
    let plain = {
        use aes::Aes128;
        use cipher::{BlockDecryptMut, KeyIvInit, block_padding::Pkcs7};
        let decryptor = cbc::Decryptor::<Aes128>::new_from_slices(&key, &[b' '; 16]).ok()?;
        decryptor.decrypt_padded_mut::<Pkcs7>(&mut buffer).ok()?
    };
    let text = String::from_utf8(plain.to_vec()).ok()?;
    key.fill(0);
    (!text.is_empty() && !text.chars().any(char::is_control)).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn antigravity_probe_timeout_covers_a_slow_local_cli() {
        assert!(ANTIGRAVITY_PROBE_TIMEOUT >= Duration::from_secs(15));
    }

    #[test]
    fn claude_usage_keeps_percent_points_and_plan() {
        let windows = claude_windows(&json!({
            "subscriptionType": "max",
            "five_hour": {"utilization": 12.5, "resets_at": "2026-12-09T06:00:00Z"},
            "seven_day": {"utilization": 40, "resets_at": "2026-12-15T00:00:00Z"},
            "seven_day_opus": {"utilization": 10, "resets_at": "2026-12-15T00:00:00Z"},
            "seven_day_sonnet": {"utilization": 20, "resets_at": "2026-12-15T00:00:00Z"}
        }));
        assert_eq!(windows.len(), 4);
        assert_eq!(windows[0]["id"], "5h");
        assert_eq!(windows[0]["kind"], "rolling_5h");
        assert_eq!(windows[0]["usedPercent"], 12.5);
        assert_eq!(windows[0]["remainingPercent"], 87.5);
        assert_eq!(windows[0]["resetsAt"], "2026-12-09T06:00:00Z");
        assert_eq!(windows[1]["id"], "weekly");
        assert_eq!(windows[1]["kind"], "weekly");
        assert_eq!(windows[2]["kind"], "model_pool");
        assert_eq!(windows[2]["label"], "Opus");
        assert!(
            windows
                .iter()
                .all(|window| !window.to_string().contains("access"))
        );
    }

    #[test]
    fn cursor_summary_uses_pool_percents_not_bonus_counts() {
        let windows = cursor_windows(&json!({
            "membershipType": "ultra",
            "billingCycleEnd": "2026-12-30T00:00:00Z",
            "individualUsage": {"plan": {
                "used": 40000, "limit": 40000, "remaining": 0,
                "autoPercentUsed": 53.45,
                "apiPercentUsed": 94.3,
                "totalPercentUsed": 54.76
            }}
        }));
        assert_eq!(windows[0]["id"], "cursor_models");
        assert_eq!(windows[0]["kind"], "model_pool");
        assert_eq!(windows[0]["label"], "Cursor Models");
        assert_eq!(windows[0]["usedPercent"], 53.45);
        assert_eq!(windows[1]["id"], "other_models");
        assert_eq!(windows[1]["label"], "Other Models");
        assert_eq!(windows[1]["usedPercent"], 94.3);
        assert_eq!(windows[2]["id"], "30d");
        assert_eq!(windows[2]["kind"], "monthly");
        assert_eq!(windows[2]["resetsAt"], "2026-12-30T00:00:00Z");
        assert_ne!(windows[0]["usedPercent"], 100.0);
    }

    #[test]
    fn antigravity_usage_only_projects_reported_reset_times() {
        let windows = antigravity_windows(&json!({
            "command": {"name": "usage", "data": {"groups": [
                {"name": "Gemini Models", "buckets": [
                    {"id": "gemini-weekly", "window": "weekly", "remaining_fraction": 0.2428, "reset_time": "2026-12-17T01:18:58Z"},
                    {"id": "gemini-5h", "window": "5h", "remaining_fraction": 0.7294, "reset_time": "2026-12-14T06:48:56Z"}
                ]},
                {"name": "Claude and GPT models", "buckets": [
                    {"id": "3p-weekly", "window": "weekly", "remaining_fraction": 1},
                    {"id": "3p-5h", "window": "5h", "remaining_fraction": 1}
                ]}
            ]}}
        }));
        assert_eq!(windows.len(), 4);
        assert_eq!(windows[0]["resetsAt"], "2026-12-17T01:18:58Z");
        assert_eq!(windows[1]["resetsAt"], "2026-12-14T06:48:56Z");
        for window in &windows[2..] {
            assert_eq!(window["remainingPercent"], 100.0);
            assert!(window.get("resetsAt").is_none());
        }
    }

    #[test]
    fn antigravity_uses_first_valid_reset_alias() {
        let mut bucket = json!({"id": "gemini-5h", "remaining_fraction": 0.5});
        for (index, key) in ["reset", "resetsAt", "resets_at", "resetTime", "reset_time"]
            .into_iter()
            .enumerate()
        {
            let time = format!("2026-12-14T06:48:0{index}Z");
            bucket[key] = json!(time);
            assert_eq!(antigravity_bucket(&bucket).unwrap()["resetsAt"], time);
        }
        bucket["reset_time"] = json!("invalid");
        assert_eq!(
            antigravity_bucket(&bucket).unwrap()["resetsAt"],
            bucket["resetTime"]
        );
    }

    #[test]
    fn antigravity_remaining_fraction_is_not_used_percent() {
        let windows = antigravity_windows(&json!({
            "status": "SUCCESS",
            "command": {"data": {"groups": [
                {"name": "Gemini Models", "buckets": [
                    {"id": "gemini-weekly", "remaining_fraction": 0.6191, "reset": "2026-12-12T22:03:40Z"},
                    {"id": "gemini-5h", "remaining_fraction": 0.9809, "reset": "2026-12-09T06:03:40Z"}
                ]},
                {"name": "Claude and GPT models", "buckets": [
                    {"id": "3p-weekly", "remaining_fraction": 0.89, "reset": "2026-12-15T00:56:11Z"},
                    {"id": "3p-5h", "remaining_fraction": 1.0, "reset": null}
                ]}
            ]}}
        }));
        assert_eq!(windows.len(), 4);
        assert_eq!(windows[0]["id"], "gemini_weekly");
        assert_eq!(windows[0]["kind"], "weekly");
        assert_eq!(windows[0]["label"], "Gemini 周");
        assert_eq!(windows[0]["resetsAt"], "2026-12-12T22:03:40Z");
        let remaining = windows[0]["remainingPercent"].as_f64().unwrap();
        assert!((remaining - 61.91).abs() < 0.001);
        assert_eq!(windows[1]["id"], "gemini_5h");
        assert_eq!(windows[1]["kind"], "rolling_5h");
        assert_eq!(windows[2]["id"], "claude_gpt_weekly");
        assert_eq!(windows[2]["label"], "Claude/GPT 周");
        assert_eq!(windows[3]["id"], "claude_gpt_5h");
        assert_eq!(windows[3]["remainingPercent"], 100.0);
        assert!(windows[3].get("resetsAt").is_none());
    }

    #[test]
    fn auth_failure_reuses_the_previous_card_as_stale() {
        let previous = vec![fresh_card(
            "codex",
            Some("Pro".into()),
            Some("acct".into()),
            vec![subscription_window(&SubscriptionQuotaSnapshot {
                provider_id: "codex".into(),
                auth_method: "oauth_chatgpt".into(),
                window: "weekly".into(),
                id: "weekly".into(),
                kind: "weekly".into(),
                available: true,
                remaining_percent: 20,
                used_percent: 80,
                plan_label: Some("Pro".into()),
                resets_at: Some("2026-12-15T00:00:00Z".into()),
                channel_id: Some("codex".into()),
            })],
        )];
        let current = vec![unavailable("codex", "auth_expired")];
        let cards = retain_stale(Some(&previous), current);
        assert_eq!(cards[0]["freshness"], "stale");
        assert_eq!(cards[0]["refreshFailure"], "auth_expired");
        assert_eq!(cards[0]["planTier"], "Pro");
        assert_eq!(cards[0]["windows"][0]["id"], "weekly");
        assert!(cards[0].get("accountKey").is_some());
    }

    #[test]
    fn cursor_safe_storage_round_trip_uses_the_known_vector() {
        let plain = decrypt_cursor_safe_storage(
            b"test-password",
            b"cursor-safe-storage:v1:djEwWYhmSnp1q+qiTrBMIfHTGiaocfNxVB1uHnqJLpROHUsh20JgXD5I7OvlinZuVGTm",
        );
        assert_eq!(
            plain.as_deref(),
            Some("eyJhbGciOiJub25lIn0.eyJzdWIiOiJhY2N0In0.e30")
        );
    }

    #[test]
    fn codex_auth_keeps_the_token_out_of_the_card() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("auth.json"),
            r#"{"tokens":{"access_token":"super-secret-token","account_id":"acct-1"}}"#,
        )
        .unwrap();
        let session = codex_session(&root.path().join("auth.json")).unwrap();
        assert_eq!(session.account.as_deref(), Some("acct-1"));
        let card = fresh_card("codex", Some("Pro".into()), session.account.clone(), vec![]);
        let encoded = card.to_string();
        assert!(!encoded.contains("super-secret-token"));
        assert_eq!(session.access.as_str(), "super-secret-token");
    }
}

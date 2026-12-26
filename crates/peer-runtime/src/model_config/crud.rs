//! Single-owner CRUD, view projection, and credential transactions for `llm-providers.json`.
//!
//! Read paths (`list_providers`, `list_groups`) are 100% lock-free snapshots so
//! concurrent UI polling can never trigger `model_config_lock_busy` write-lock storms.
//! Write paths coordinate `ModelConfigStore` transactions with `HelperClient` Vault CAS/CRUD.
use super::catalog_data::{
    CHATGPT_SUBSCRIPTION_BASE_URL, CHATGPT_SUBSCRIPTION_NAME, DEEPSEEK_ANTHROPIC_BASE_URL,
    GROK_OFFICIAL_NAME, default_subscription_model, defaults_for_channel, infer_channel_id,
    is_oauth_auth_method, legacy_provider_for_wire, normalize_auth_method, normalize_channel_id,
    resolve_channel_view, resolve_service_template_id, resolve_subscription_context_window,
    retired_model_config_code, sort_reasoning_efforts, subscription_catalog_entries,
    subscription_model_metadata, validate_custom_headers,
};
use crate::{
    CancellationToken,
    credentials::{CredentialError, HelperClient, Secret},
    model_oauth::token::Token,
};
use peer_store::{ModelConfigStore, StoreError};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

const LEGACY_OAUTH_CLIENT_FIELDS: &[&str] = &[
    "oauthClientId",
    "oauthClientSecret",
    "oauthClientSecretConfigured",
];

const MODEL_PRICE_FIELDS: &[&str] = &[
    "inputPrice",
    "outputPrice",
    "cacheWritePrice",
    "cacheReadPrice",
    "currency",
    "longContextInputThreshold",
    "longContextInputPrice",
    "longContextOutputPrice",
    "longContextCacheReadPrice",
];

const CHANNEL_EXCLUDED_MODEL_FIELDS: &[&str] = &[
    "model",
    "modelLabel",
    "metadataSource",
    "pricingSource",
    "metadataSyncedAt",
    "contextWindow",
    "maxOutputTokens",
    "modelOptions",
    "modelOptionValues",
    "inputPrice",
    "outputPrice",
    "cacheWritePrice",
    "cacheReadPrice",
    "currency",
    "longContextInputThreshold",
    "longContextInputPrice",
    "longContextCacheReadPrice",
    "longContextOutputPrice",
    "supportsVision",
    "supportsReasoning",
    "supportsPromptCaching",
    "reasoningParamStyle",
    "reasoningEffortMap",
    "reasoningEffortLevels",
    "reasoningEffortValues",
    "enabled",
    "isDefault",
    "apiKey",
    "oauthTokens",
    "oauthClientId",
    "oauthClientSecret",
    "oauthClientSecretConfigured",
];

type UsageRevisionMap = HashMap<(PathBuf, String), (String, String)>;

static USAGE_REVISIONS: LazyLock<Mutex<UsageRevisionMap>> = LazyLock::new(Default::default);

pub fn invalidate_account_usage_revision(home: &Path, group_id: &str) {
    if let Ok(mut guard) = USAGE_REVISIONS.lock() {
        guard.remove(&(home.to_path_buf(), group_id.to_owned()));
    }
}

fn account_usage_revision(home: &Path, item: &Value) -> String {
    let group_id = group_key(item);
    let identity = json!([
        group_id,
        item.get("channelId"),
        item.get("provider"),
        item.get("authMethod"),
        item.get("baseUrl"),
        item.get("apiKeyConfigured"),
        item.get("oauthConfigured"),
        item.get("oauthAccountId"),
        item.get("oauthEmail"),
        item.get("oauthExpires"),
    ])
    .to_string();
    let key = (home.to_path_buf(), group_id);
    if let Ok(mut guard) = USAGE_REVISIONS.lock() {
        if let Some((prev_id, rev)) = guard.get(&key)
            && prev_id == &identity
        {
            return rev.clone();
        }
        let rev = Uuid::new_v4().to_string();
        guard.insert(key, (identity, rev.clone()));
        return rev;
    }
    Uuid::new_v4().to_string()
}

pub fn now_iso() -> String {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_owned())
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn mask_api_key(key: &str) -> String {
    if key.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = key.chars().collect();
    if chars.len() <= 8 {
        return "****".to_owned();
    }
    let prefix: String = chars[..4].iter().collect();
    let suffix: String = chars[chars.len() - 4..].iter().collect();
    format!("{prefix}...{suffix}")
}

pub fn group_key(item: &Value) -> String {
    item.get("groupId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            item.get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_default()
        .to_owned()
}

pub fn valid_group_id(group_id: &str) -> bool {
    !group_id.is_empty()
        && group_id.len() <= 200
        && !group_id.contains("..")
        && group_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

pub fn valid_subscription_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.contains("..")
        && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

pub fn derive_oauth_status(item: &Value, current_ms: u64) -> Option<Value> {
    let auth = item
        .get("authMethod")
        .and_then(Value::as_str)
        .unwrap_or("api_key");
    if !is_oauth_auth_method(auth) {
        return None;
    }
    if item.get("oauthConfigured").and_then(Value::as_bool) != Some(true) {
        return Some(json!({ "status": "disconnected" }));
    }
    let expires = item
        .get("oauthExpires")
        .and_then(|v| v.as_u64().or_else(|| v.as_f64().map(|n| n as u64)));
    let expires_at = expires.and_then(|ms| {
        OffsetDateTime::from_unix_timestamp_nanos(ms as i128 * 1_000_000)
            .ok()
            .and_then(|dt| dt.format(&Rfc3339).ok())
    });
    let status = if expires.is_some_and(|exp| exp <= current_ms) {
        "expired"
    } else {
        "connected"
    };
    let mut obj = Map::new();
    obj.insert("status".into(), json!(status));
    if let Some(account_id) = item
        .get("oauthAccountId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        obj.insert("accountId".into(), json!(account_id));
    }
    if let Some(exp) = expires_at {
        obj.insert("expiresAt".into(), json!(exp));
    }
    Some(Value::Object(obj))
}

fn has_legacy_inline_secret(item: &Value) -> bool {
    item.get("apiKey").is_some_and(|v| !v.is_null())
        || item.get("oauthTokens").is_some_and(|v| !v.is_null())
}

fn has_legacy_wire_override(item: &Value) -> bool {
    let Some(ov) = item.get("wireOverride").and_then(Value::as_str) else {
        return false;
    };
    let auth = item
        .get("authMethod")
        .and_then(Value::as_str)
        .unwrap_or("api_key");
    if is_oauth_auth_method(auth) {
        return true;
    }
    let channel_id = item
        .get("channelId")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| infer_channel_id(item));
    channel_id == "deepseek" && matches!(ov, "openai-chat" | "openai-responses")
}

fn normalize_model_option_values(value: Option<&Value>) -> Option<Value> {
    let obj = value?.as_object()?;
    let mut normalized = Map::new();
    for (k, v) in obj {
        if k.is_empty() {
            continue;
        }
        match v {
            Value::String(_) | Value::Bool(_) => {
                normalized.insert(k.clone(), v.clone());
            }
            Value::Number(n) if n.as_f64().is_some_and(f64::is_finite) => {
                normalized.insert(k.clone(), v.clone());
            }
            _ => {}
        }
    }
    (!normalized.is_empty()).then_some(Value::Object(normalized))
}

fn normalize_model_options(value: Option<&Value>) -> Option<Value> {
    let arr = value?.as_array()?;
    let normalized: Vec<Value> = arr
        .iter()
        .filter(|def| {
            def.is_object()
                && def["id"].as_str().is_some_and(|s| !s.trim().is_empty())
                && def["kind"].as_str() == Some("select")
                && def["choices"].is_array()
        })
        .cloned()
        .collect();
    (!normalized.is_empty()).then_some(Value::Array(normalized))
}

fn next_copy_name(raw_name: &str, existing_names: &[String]) -> String {
    let taken: HashSet<&str> = existing_names.iter().map(String::as_str).collect();
    let name = raw_name.trim();
    let name = if name.is_empty() { "Untitled" } else { name };
    let is_cjk = name.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
    if is_cjk {
        let base = strip_cjk_copy_suffix(name);
        let mut candidate = format!("{base} 副本");
        let mut n = 2usize;
        while taken.contains(candidate.as_str()) {
            candidate = format!("{base} 副本 {n}");
            n += 1;
        }
        return candidate;
    }
    let base = strip_en_copy_suffix(name);
    let mut candidate = format!("{base} (Copy)");
    let mut n = 2usize;
    while taken.contains(candidate.as_str()) {
        candidate = format!("{base} (Copy {n})");
        n += 1;
    }
    candidate
}

fn strip_cjk_copy_suffix(name: &str) -> &str {
    let trimmed = name.trim_end();
    if let Some(pos) = trimmed.rfind("副本") {
        let after = trimmed[pos + "副本".len()..].trim();
        if after.is_empty() || after.bytes().all(|b| b.is_ascii_digit()) {
            let before = trimmed[..pos].trim_end();
            if !before.is_empty() {
                return before;
            }
        }
    }
    name
}

fn strip_en_copy_suffix(name: &str) -> &str {
    let trimmed = name.trim_end();
    if let Some(stripped) = trimmed.strip_suffix(')')
        && let Some(open) = stripped.rfind('(')
    {
        let inner = stripped[open + 1..].trim();
        if inner.eq_ignore_ascii_case("copy")
            || (inner.len() > 4
                && inner[..4].eq_ignore_ascii_case("copy")
                && inner[4..].trim().bytes().all(|b| b.is_ascii_digit())
                && !inner[4..].trim().is_empty())
        {
            let before = stripped[..open].trim_end();
            if !before.is_empty() {
                return before;
            }
        }
    }
    name
}

fn next_copy_model_id(base_model: &str, existing_models: &[String]) -> String {
    let base = base_model.trim();
    let base = if base.is_empty() { "model" } else { base };
    let taken: HashSet<&str> = existing_models
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    let candidate = format!("{base}-copy");
    if !taken.contains(candidate.as_str()) {
        return candidate;
    }
    let mut n = 2usize;
    loop {
        let next = format!("{base}-copy-{n}");
        if !taken.contains(next.as_str()) {
            return next;
        }
        n += 1;
    }
}

fn apply_subscription_model_metadata(item: &mut Map<String, Value>) {
    let src = item
        .get("metadataSource")
        .and_then(Value::as_str)
        .unwrap_or("");
    if matches!(src, "remote" | "manual") {
        return;
    }
    let model = item.get("model").and_then(Value::as_str).unwrap_or("");
    let Some(meta) = subscription_model_metadata(model) else {
        return;
    };
    for field in [
        "maxOutputTokens",
        "inputPrice",
        "outputPrice",
        "cacheReadPrice",
        "longContextInputThreshold",
        "longContextInputPrice",
        "longContextCacheReadPrice",
        "longContextOutputPrice",
    ] {
        if let Some(val) = meta.get(field).filter(|v| !v.is_null()) {
            item.insert(field.into(), val.clone());
        }
    }
    item.remove("cacheWritePrice");
    let supports_prompt_caching = meta
        .get("supportsPromptCaching")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| meta.get("cacheReadPrice").is_some_and(|v| !v.is_null()));
    item.insert(
        "supportsPromptCaching".into(),
        json!(supports_prompt_caching),
    );
    if let Some(v) = meta.get("supportsVision").filter(|v| !v.is_null()) {
        item.insert("supportsVision".into(), v.clone());
    }
    if let Some(v) = meta.get("supportsReasoning").filter(|v| !v.is_null()) {
        item.insert("supportsReasoning".into(), v.clone());
    }
    if let Some(opts) = normalize_model_options(meta.get("modelOptions")) {
        item.insert("modelOptions".into(), opts);
    } else {
        item.remove("modelOptions");
    }
    if let Some(ctx) =
        resolve_subscription_context_window(Some(meta), item.get("modelOptionValues"))
    {
        item.insert("contextWindow".into(), json!(ctx));
    }
    if let Some(levels) = meta.get("reasoningEffortLevels").and_then(Value::as_array) {
        item.insert("reasoningEffortLevels".into(), Value::Array(levels.clone()));
    } else {
        item.remove("reasoningEffortLevels");
    }
}

fn normalize_item_in_memory(item: &mut Map<String, Value>) {
    let val = Value::Object(item.clone());
    if item
        .get("channelId")
        .and_then(Value::as_str)
        .is_none_or(|s| s.trim().is_empty())
    {
        item.insert("channelId".into(), json!(infer_channel_id(&val)));
    }
    if has_legacy_wire_override(&Value::Object(item.clone())) {
        item.remove("wireOverride");
    }
    let auth = item
        .get("authMethod")
        .and_then(Value::as_str)
        .unwrap_or("api_key")
        .to_owned();
    if auth == "oauth_chatgpt" {
        item.insert("channelId".into(), json!("openai"));
    } else if auth == "oauth_grok" {
        item.insert("name".into(), json!(GROK_OFFICIAL_NAME));
        item.insert("channelId".into(), json!("grok"));
    }

    let channel_id = item
        .get("channelId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if channel_id == "deepseek" {
        let base_url = item
            .get("baseUrl")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim_end_matches('/');
        if base_url.is_empty()
            || base_url == "https://api.deepseek.com"
            || base_url == "https://api.deepseek.com/v1"
        {
            item.insert("baseUrl".into(), json!(DEEPSEEK_ANTHROPIC_BASE_URL));
        }
        if item.get("provider").and_then(Value::as_str) == Some("openai") {
            item.insert("provider".into(), json!("anthropic"));
        }
        item.insert(
            "reasoningEffortLevels".into(),
            json!(["off", "low", "high", "max"]),
        );
        item.insert("reasoningDefaultEffort".into(), json!("high"));
        item.insert("supportsReasoning".into(), json!(true));
        item.insert(
            "reasoningParamStyle".into(),
            json!("anthropic-enabled-output-effort"),
        );
    } else if matches!(channel_id.as_str(), "kimi-coding-plan" | "moonshot") {
        item.insert(
            "reasoningEffortLevels".into(),
            json!(["off", "low", "default", "max"]),
        );
        item.insert("reasoningDefaultEffort".into(), json!("default"));
        item.insert("supportsReasoning".into(), json!(true));
        item.insert("reasoningParamStyle".into(), json!("openai-effort"));
    } else if channel_id == "grok" {
        item.insert(
            "reasoningEffortLevels".into(),
            json!(["low", "medium", "high", "xhigh"]),
        );
        item.insert("reasoningDefaultEffort".into(), json!("high"));
        item.insert("supportsReasoning".into(), json!(true));
        item.insert("reasoningParamStyle".into(), json!("openai-effort"));
    }

    if let Some(headers) = item.get("customHeaders").filter(|v| v.is_object())
        && validate_custom_headers(headers).is_err()
    {
        item.insert("customHeadersInvalid".into(), json!(true));
    }

    if auth == "oauth_chatgpt" {
        let src = item
            .get("metadataSource")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let model = item.get("model").and_then(Value::as_str).unwrap_or("");
        let label = item
            .get("modelLabel")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let legacy_matches: Vec<&Value> =
            if model == "gpt-5.5" && !matches!(src.as_str(), "manual" | "remote") {
                subscription_catalog_entries()
                    .iter()
                    .filter(|m| m["label"].as_str() == Some(label))
                    .collect()
            } else {
                Vec::new()
            };
        if model.is_empty() || legacy_matches.len() == 1 {
            let next_model = legacy_matches
                .first()
                .and_then(|m| m["id"].as_str())
                .unwrap_or_else(|| default_subscription_model());
            item.insert("model".into(), json!(next_model));
        }
        if !matches!(src.as_str(), "manual" | "remote") {
            item.insert("supportsReasoning".into(), json!(true));
            apply_subscription_model_metadata(item);
            let cur_model = item.get("model").and_then(Value::as_str).unwrap_or("");
            if let Some(meta_label) =
                subscription_model_metadata(cur_model).and_then(|m| m["label"].as_str())
            {
                item.insert("modelLabel".into(), json!(meta_label));
            }
        }
    }

    if item
        .get("groupId")
        .and_then(Value::as_str)
        .is_none_or(|s| s.is_empty())
        && let Some(id) = item.get("id").cloned()
    {
        item.insert("groupId".into(), id);
    }

    for field in LEGACY_OAUTH_CLIENT_FIELDS {
        item.remove(*field);
    }
}

fn channel_from_item(item: &Value, existing: Option<&Value>) -> Value {
    let mut channel = existing
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if let Some(obj) = item.as_object() {
        for (k, v) in obj {
            if k == "spendBudget" {
                continue;
            }
            channel.insert(k.clone(), v.clone());
        }
    }
    let gid = group_key(item);
    channel.insert("id".into(), json!(gid));
    channel.insert("groupId".into(), json!(gid));
    if has_legacy_wire_override(&Value::Object(channel.clone()))
        || channel.get("wireOverride").is_some_and(Value::is_null)
    {
        channel.remove("wireOverride");
    }
    for field in CHANNEL_EXCLUDED_MODEL_FIELDS {
        channel.remove(*field);
    }
    Value::Object(channel)
}

pub struct NormalizedConfig {
    pub root: Value,
    pub channels: Vec<Value>,
    pub models: Vec<Value>,
    pub items: Vec<Value>,
}

fn read_stored_raw(home: &Path) -> Result<Value, String> {
    let store = ModelConfigStore::new(home);
    for attempt in 0..5 {
        match store.read() {
            Ok(snapshot) => return Ok(snapshot.value),
            Err(StoreError::VersionChanged) if attempt < 4 => continue,
            Err(StoreError::InvalidInput) => {
                // Support read-only projection of legacy v1 array/{providers} files.
                let path = home.join("llm-providers.json");
                let bytes =
                    std::fs::read(&path).map_err(|_| "model_config_unavailable".to_owned())?;
                if bytes.len() > 1024 * 1024 {
                    return Err("model_config_limit".to_owned());
                }
                let val: Value = serde_json::from_slice(&bytes)
                    .map_err(|_| "model_config_invalid".to_owned())?;
                if val.is_array() || val.get("providers").is_some_and(Value::is_array) {
                    return Ok(val);
                }
                return Err("model_config_invalid".to_owned());
            }
            Err(err) => return Err(format!("model_config_read_failed:{err:?}")),
        }
    }
    Err("model_config_changed".to_owned())
}

fn normalize_document(doc: Value) -> Result<NormalizedConfig, String> {
    let (channels, raw_models) = if let Some(arr) = doc.as_array() {
        let mut ch_map: Vec<(String, Value)> = Vec::new();
        for item in arr {
            let gid = group_key(item);
            if !ch_map.iter().any(|(k, _)| k == &gid) || retired_model_config_code(item).is_none() {
                if let Some(slot) = ch_map.iter_mut().find(|(k, _)| k == &gid) {
                    slot.1 = channel_from_item(item, None);
                } else {
                    ch_map.push((gid, channel_from_item(item, None)));
                }
            }
        }
        (ch_map.into_iter().map(|(_, v)| v).collect(), arr.clone())
    } else if let Some(arr) = doc.get("providers").and_then(Value::as_array) {
        let mut ch_map: Vec<(String, Value)> = Vec::new();
        for item in arr {
            let gid = group_key(item);
            if !ch_map.iter().any(|(k, _)| k == &gid) || retired_model_config_code(item).is_none() {
                if let Some(slot) = ch_map.iter_mut().find(|(k, _)| k == &gid) {
                    slot.1 = channel_from_item(item, None);
                } else {
                    ch_map.push((gid, channel_from_item(item, None)));
                }
            }
        }
        (ch_map.into_iter().map(|(_, v)| v).collect(), arr.clone())
    } else if doc["channels"].is_array() && doc["models"].is_array() {
        (
            doc["channels"].as_array().cloned().unwrap_or_default(),
            doc["models"].as_array().cloned().unwrap_or_default(),
        )
    } else {
        return Err("model_config_invalid".to_owned());
    };

    let clean_channels: Vec<Value> = channels
        .into_iter()
        .map(|mut ch| {
            if retired_model_config_code(&ch).is_none()
                && let Some(obj) = ch.as_object_mut()
            {
                for field in LEGACY_OAUTH_CLIENT_FIELDS {
                    obj.remove(*field);
                }
                if has_legacy_wire_override(&Value::Object(obj.clone())) {
                    obj.remove("wireOverride");
                }
            }
            ch
        })
        .collect();

    let channel_map: HashMap<String, &Value> = clean_channels
        .iter()
        .map(|ch| (group_key(ch), ch))
        .collect();

    let mut items = Vec::new();
    for model in &raw_models {
        let gid = group_key(model);
        let ch = channel_map.get(&gid).copied();
        if retired_model_config_code(model).is_some()
            || ch.is_some_and(|c| retired_model_config_code(c).is_some())
        {
            continue;
        }
        let mut merged = Map::new();
        if let Some(ch_obj) = ch.and_then(Value::as_object) {
            for (k, v) in ch_obj {
                merged.insert(k.clone(), v.clone());
            }
        }
        if let Some(m_obj) = model.as_object() {
            for (k, v) in m_obj {
                merged.insert(k.clone(), v.clone());
            }
        }
        if let Some(c) = ch {
            merged.insert("groupId".into(), json!(group_key(c)));
            if let Some(budget) = c.get("spendBudget") {
                merged.insert("spendBudget".into(), budget.clone());
            } else {
                merged.remove("spendBudget");
            }
            if model.get("reasoningEffortValues").is_none() {
                merged.remove("reasoningEffortValues");
            }
        }
        normalize_item_in_memory(&mut merged);
        items.push(Value::Object(merged));
    }

    Ok(NormalizedConfig {
        root: doc,
        channels: clean_channels,
        models: raw_models,
        items,
    })
}

fn retired_binding_code_in(doc: &NormalizedConfig, id: &str) -> Option<&'static str> {
    let ch_map: HashMap<String, &Value> =
        doc.channels.iter().map(|ch| (group_key(ch), ch)).collect();
    if let Some(model) = doc.models.iter().find(|m| m["id"].as_str() == Some(id)) {
        return retired_model_config_code(model).or_else(|| {
            ch_map
                .get(&group_key(model))
                .and_then(|c| retired_model_config_code(c))
        });
    }
    ch_map.get(id).and_then(|c| retired_model_config_code(c))
}

fn build_v2_document(
    previous: &NormalizedConfig,
    items: &[Value],
    channels_override: Option<&[Value]>,
) -> Value {
    let mut channel_order: Vec<String> = Vec::new();
    let mut channel_map: HashMap<String, Value> = HashMap::new();
    let base_channels = channels_override.unwrap_or(&previous.channels);
    for ch in base_channels {
        let gid = group_key(ch);
        if !channel_map.contains_key(&gid) {
            channel_order.push(gid.clone());
        }
        channel_map.insert(gid, ch.clone());
    }
    for item in items {
        let gid = group_key(item);
        let existing = channel_map.get(&gid);
        let updated = channel_from_item(item, existing);
        if !channel_map.contains_key(&gid) {
            channel_order.push(gid.clone());
        }
        channel_map.insert(gid, updated);
    }

    let mut models: Vec<Value> = items
        .iter()
        .map(|item| {
            let gid = group_key(item);
            let mut m = item.as_object().cloned().unwrap_or_default();
            if let Some(ch_obj) = channel_map.get(&gid).and_then(Value::as_object) {
                for field in ch_obj.keys() {
                    if field == "wireOverride"
                        && m.get("wireOverride") != ch_obj.get("wireOverride")
                    {
                        continue;
                    }
                    if field != "id" && field != "groupId" {
                        m.remove(field);
                    }
                }
            }
            m.remove("spendBudget");
            m.remove("apiKey");
            m.remove("oauthTokens");
            for field in LEGACY_OAUTH_CLIENT_FIELDS {
                m.remove(*field);
            }
            if let Some(id) = item.get("id").cloned() {
                m.insert("id".into(), id);
            }
            m.insert("groupId".into(), json!(gid));
            Value::Object(m)
        })
        .collect();

    // Preserve original retired rows untouched on writes to unrelated models.
    let prev_ch_map: HashMap<String, &Value> = previous
        .channels
        .iter()
        .map(|ch| (group_key(ch), ch))
        .collect();
    for m in &previous.models {
        let is_retired = retired_model_config_code(m).is_some()
            || prev_ch_map
                .get(&group_key(m))
                .is_some_and(|c| retired_model_config_code(c).is_some());
        if is_retired {
            models.push(m.clone());
        }
    }

    let channels: Vec<Value> = channel_order
        .into_iter()
        .filter_map(|gid| channel_map.remove(&gid))
        .collect();

    let mut root = previous.root.as_object().cloned().unwrap_or_default();
    root.remove("providers");
    root.insert("version".into(), json!(2));
    root.insert("channels".into(), Value::Array(channels));
    root.insert("models".into(), Value::Array(models));
    Value::Object(root)
}

pub fn to_view(home: &Path, item: &Value) -> Value {
    let legacy_inline = has_legacy_inline_secret(item);
    let now = now_ms();
    let oauth_status = if legacy_inline {
        let auth = item
            .get("authMethod")
            .and_then(Value::as_str)
            .unwrap_or("api_key");
        is_oauth_auth_method(auth).then(|| json!({ "status": "disconnected" }))
    } else {
        derive_oauth_status(item, now)
    };

    let mut resolve_input = item.as_object().cloned().unwrap_or_default();
    if resolve_input
        .get("supportsPromptCaching")
        .is_none_or(Value::is_null)
    {
        resolve_input.remove("supportsPromptCaching");
    }
    if let Some(acc) = oauth_status.as_ref().and_then(|s| s["accountId"].as_str()) {
        resolve_input.insert("accountId".into(), json!(acc));
    }
    let has_cred = !legacy_inline
        && (item["apiKeyConfigured"].as_bool() == Some(true)
            || item["oauthConfigured"].as_bool() == Some(true));
    let resolved = resolve_channel_view(
        &Value::Object(resolve_input),
        if has_cred { "configured" } else { "" },
    )
    .ok();

    let synced_effort_levels: Vec<String> = item
        .get("reasoningEffortValues")
        .and_then(Value::as_array)
        .map(|arr| {
            let mapped: Vec<String> = arr
                .iter()
                .filter_map(Value::as_str)
                .map(|s| {
                    let e = s.trim().to_ascii_lowercase();
                    if matches!(e.as_str(), "none" | "minimal") {
                        "off".to_owned()
                    } else {
                        e
                    }
                })
                .filter(|s| !s.is_empty())
                .collect();
            sort_reasoning_efforts(&mapped)
        })
        .unwrap_or_default();

    let channel_id = item
        .get("channelId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| infer_channel_id(item));
    let auth_method = item
        .get("authMethod")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("api_key");
    let fixed_channel = matches!(
        channel_id.as_str(),
        "deepseek" | "kimi-coding-plan" | "moonshot" | "grok" | "opencode-go"
    );

    let item_effort_levels: Option<Vec<String>> = item
        .get("reasoningEffortLevels")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .filter(|v: &Vec<String>| !v.is_empty());

    let reasoning_effort_levels = if !synced_effort_levels.is_empty() {
        Some(synced_effort_levels)
    } else if fixed_channel {
        resolved
            .as_ref()
            .and_then(|r| r.reasoning_effort_levels.clone())
            .or(item_effort_levels)
    } else {
        item_effort_levels.or_else(|| {
            resolved
                .as_ref()
                .and_then(|r| r.reasoning_effort_levels.clone())
        })
    };

    let reasoning_param_style = if fixed_channel {
        resolved
            .as_ref()
            .map(|r| r.reasoning_param_style.clone())
            .or_else(|| {
                item.get("reasoningParamStyle")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
    } else {
        item.get("reasoningParamStyle")
            .and_then(Value::as_str)
            .map(str::to_owned)
    };

    let reasoning_effort_map = if fixed_channel {
        resolved
            .as_ref()
            .and_then(|r| r.reasoning_effort_map.clone())
            .or_else(|| {
                item.get("reasoningEffortMap")
                    .filter(|v| !v.is_null())
                    .cloned()
            })
    } else {
        item.get("reasoningEffortMap")
            .filter(|v| !v.is_null())
            .cloned()
    };

    let reasoning_default_effort = if fixed_channel {
        resolved
            .as_ref()
            .and_then(|r| r.reasoning_default_effort.clone())
            .or_else(|| {
                item.get("reasoningDefaultEffort")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
    } else {
        item.get("reasoningDefaultEffort")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| {
                resolved
                    .as_ref()
                    .and_then(|r| r.reasoning_default_effort.clone())
            })
    };

    let supports_prompt_caching = item
        .get("supportsPromptCaching")
        .and_then(Value::as_bool)
        .or_else(|| {
            resolved
                .as_ref()
                .filter(|r| r.supports_prompt_caching)
                .map(|_| true)
        });

    let service_template_id = item
        .get("serviceTemplateId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| resolve_service_template_id(&channel_id, auth_method));

    let api_key_configured = if legacy_inline {
        false
    } else if is_oauth_auth_method(auth_method) {
        oauth_status.as_ref().and_then(|s| s["status"].as_str()) == Some("connected")
    } else {
        item.get("apiKeyConfigured").and_then(Value::as_bool) == Some(true)
    };

    let mut out = Map::new();
    let gid = group_key(item);
    out.insert(
        "id".into(),
        item.get("id").cloned().unwrap_or_else(|| json!(gid)),
    );
    out.insert("groupId".into(), json!(gid));
    if let Some(p) = item.get("provider").filter(|v| !v.is_null()) {
        out.insert("provider".into(), p.clone());
    }
    out.insert("channelId".into(), json!(channel_id));
    if let Some(r) = &resolved {
        out.insert("resolvedWire".into(), json!(r.wire));
    }
    if let Some(w) = item.get("wireOverride").filter(|v| !v.is_null()) {
        out.insert("wireOverride".into(), w.clone());
    }
    out.insert("authMethod".into(), json!(auth_method));
    if let Some(status) = oauth_status {
        out.insert("oauthStatus".into(), status);
    }
    out.insert(
        "accountUsageRevision".into(),
        json!(account_usage_revision(home, item)),
    );
    for key in [
        "name",
        "baseUrl",
        "model",
        "enabled",
        "isDefault",
        "createdAt",
    ] {
        if let Some(v) = item.get(key).filter(|v| !v.is_null()) {
            out.insert(key.into(), v.clone());
        }
    }
    for key in [
        "modelLabel",
        "metadataSource",
        "pricingSource",
        "currency",
        "spendBudget",
        "metadataSyncedAt",
        "contextWindow",
        "maxOutputTokens",
        "inputPrice",
        "outputPrice",
        "cacheWritePrice",
        "cacheReadPrice",
        "longContextInputThreshold",
        "longContextInputPrice",
        "longContextCacheReadPrice",
        "longContextOutputPrice",
        "supportsVision",
        "supportsReasoning",
        "customHeaders",
        "customHeadersInvalid",
        "configVersion",
        "lastCheckedAt",
        "lastSuccessAt",
        "lastErrorCategory",
        "lastDiagnostic",
    ] {
        if let Some(v) = item.get(key).filter(|v| {
            !v.is_null()
                && !matches!(v, Value::String(s) if s.is_empty())
                && (!matches!(key, "spendBudget" | "customHeaders") || v.is_object())
        }) {
            out.insert(key.into(), v.clone());
        }
    }
    if let Some(opts) = normalize_model_options(item.get("modelOptions")) {
        out.insert("modelOptions".into(), opts);
    }
    if let Some(vals) = normalize_model_option_values(item.get("modelOptionValues")) {
        out.insert("modelOptionValues".into(), vals);
    }
    if let Some(v) = supports_prompt_caching {
        out.insert("supportsPromptCaching".into(), json!(v));
    }
    if let Some(vals) = item
        .get("reasoningEffortValues")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    {
        out.insert("reasoningEffortValues".into(), Value::Array(vals.clone()));
    }
    if let Some(v) = reasoning_param_style {
        out.insert("reasoningParamStyle".into(), json!(v));
    }
    if let Some(v) = reasoning_effort_map.filter(Value::is_object) {
        out.insert("reasoningEffortMap".into(), v);
    }
    if let Some(v) = reasoning_effort_levels {
        out.insert("reasoningEffortLevels".into(), json!(v));
    }
    if let Some(v) = reasoning_default_effort {
        out.insert("reasoningDefaultEffort".into(), json!(v));
    }
    if let Some(v) = service_template_id {
        out.insert("serviceTemplateId".into(), json!(v));
    }
    if legacy_inline {
        out.insert("connectionState".into(), json!("needs_attention"));
        out.insert(
            "connectionStateReason".into(),
            json!("credential_migration_required"),
        );
        out.insert("credentialMigrationRequired".into(), json!(true));
        out.insert(
            "credentialErrorCode".into(),
            json!("credential_migration_required"),
        );
    } else {
        if let Some(v) = item
            .get("connectionState")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            out.insert("connectionState".into(), json!(v));
        }
        if let Some(v) = item
            .get("connectionStateReason")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            out.insert("connectionStateReason".into(), json!(v));
        }
    }
    out.insert(
        "apiKeyMasked".into(),
        json!(if legacy_inline {
            ""
        } else {
            item.get("apiKeyMasked")
                .and_then(Value::as_str)
                .unwrap_or("")
        }),
    );
    out.insert("apiKeyConfigured".into(), json!(api_key_configured));
    Value::Object(out)
}

/// Pure lock-free read of all configured model views.
pub fn list_providers(home: &Path) -> Result<Vec<Value>, String> {
    let raw = read_stored_raw(home)?;
    let normalized = normalize_document(raw)?;
    Ok(normalized
        .items
        .iter()
        .map(|item| to_view(home, item))
        .collect())
}

/// Pure lock-free read of all channel groups (including empty channels without models).
pub fn list_groups(home: &Path) -> Result<Vec<Value>, String> {
    let raw = read_stored_raw(home)?;
    let normalized = normalize_document(raw)?;
    project_groups(home, &normalized)
}

fn project_groups(home: &Path, normalized: &NormalizedConfig) -> Result<Vec<Value>, String> {
    let mut by_group: HashMap<String, Vec<&Value>> = HashMap::new();
    for model in &normalized.items {
        by_group.entry(group_key(model)).or_default().push(model);
    }
    let mut result = Vec::new();
    for channel in &normalized.channels {
        if retired_model_config_code(channel).is_some() {
            continue;
        }
        let gid = group_key(channel);
        if let Some(group_models) = by_group.get(&gid)
            && !group_models.is_empty()
        {
            for model in group_models {
                result.push(to_view(home, model));
            }
            continue;
        }
        let mut rep = channel.as_object().cloned().unwrap_or_default();
        rep.insert("id".into(), json!(gid));
        rep.insert("groupId".into(), json!(gid));
        rep.insert("model".into(), json!(""));
        rep.insert("enabled".into(), json!(false));
        rep.insert("isDefault".into(), json!(false));
        if rep
            .get("createdAt")
            .and_then(Value::as_str)
            .is_none_or(|s| s.is_empty())
        {
            rep.insert("createdAt".into(), json!(now_iso()));
        }
        let mut view = to_view(home, &Value::Object(rep));
        if let Some(obj) = view.as_object_mut() {
            obj.insert("id".into(), json!(gid));
            obj.insert("groupId".into(), json!(gid));
            obj.insert("model".into(), json!(""));
        }
        result.push(view);
    }
    Ok(result)
}

/// Returns `(group_id, auth_method, fingerprint)` tuples for distinct configured OAuth
/// channels whose token is expired or within `lead_ms` of expiry. Lock-free & read-only.
pub fn list_expired_oauth_candidates(
    home: &Path,
    lead_ms: u64,
) -> Result<Vec<(String, String, String)>, String> {
    let normalized = read_normalized_items(home)?;
    let now = now_ms();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in &normalized.items {
        let auth = item
            .get("authMethod")
            .and_then(Value::as_str)
            .unwrap_or("api_key");
        if !matches!(auth, "oauth_chatgpt" | "oauth_grok") {
            continue;
        }
        if item.get("oauthConfigured").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        let gid = group_key(item);
        if gid.is_empty() || !seen.insert(gid.clone()) {
            continue;
        }
        let expires_soon = item
            .get("oauthExpires")
            .and_then(Value::as_u64)
            .is_some_and(|exp| exp <= now.saturating_add(lead_ms));
        if !expires_soon {
            continue;
        }
        let fingerprint =
            json!([item.get("oauthExpires"), item.get("oauthAccountId"),]).to_string();
        out.push((gid, auth.to_owned(), fingerprint));
    }
    Ok(out)
}

/// Read-only helper returning normalized raw items for internal runtime operations
/// (connectivity check, models list, account usage) without acquiring write locks.
pub(crate) fn read_normalized_items(home: &Path) -> Result<NormalizedConfig, String> {
    let raw = read_stored_raw(home)?;
    normalize_document(raw)
}

// ── Credential Helper Transactions ─────────────────────────────────────────

fn api_key_vault_key(group_id: &str) -> String {
    format!("model/{group_id}/api-key")
}

fn oauth_vault_key(group_id: &str) -> String {
    format!("model/{group_id}/oauth-tokens")
}

fn secret_digest(s: &str) -> [u8; 32] {
    Sha256::digest(s.as_bytes()).into()
}

fn has_refresh_intent(raw: &str) -> bool {
    serde_json::from_str::<Value>(raw)
        .ok()
        .is_some_and(|v| v.is_object() && v.get("peerModelRefresh").is_some())
}

async fn write_verified_secret(
    helper: &HelperClient,
    key: &str,
    secret: Option<&str>,
    cancel: &CancellationToken,
) -> Result<(), String> {
    match secret.filter(|s| !s.is_empty()) {
        None => {
            helper
                .delete(key, cancel)
                .await
                .map_err(|e| e.to_string())?;
            let verify = helper.get(key, cancel).await.map_err(|e| e.to_string())?;
            if verify.is_some() {
                return Err("credential_delete_verify_failed".to_owned());
            }
            Ok(())
        }
        Some(val) => {
            helper
                .set(key, val, cancel)
                .await
                .map_err(|e| e.to_string())?;
            let verify = if key.ends_with("/oauth-tokens")
                && has_refresh_intent(val)
                && helper
                    .supports_model_oauth_cas(cancel)
                    .await
                    .unwrap_or(false)
            {
                helper
                    .get_snapshot(key, cancel)
                    .await
                    .map_err(|e| e.to_string())?
                    .secret
            } else {
                helper.get(key, cancel).await.map_err(|e| e.to_string())?
            };
            if verify
                .as_ref()
                .is_none_or(|s| secret_digest(s.expose()) != secret_digest(val))
            {
                return Err("credential_migration_verify_failed".to_owned());
            }
            Ok(())
        }
    }
}

struct GroupSecretSnapshot {
    api_key: Option<Secret>,
    oauth_tokens: Option<Secret>,
}

async fn snapshot_group_secrets(
    helper: &HelperClient,
    group_id: &str,
    cancel: &CancellationToken,
) -> Result<GroupSecretSnapshot, String> {
    let api_key = helper
        .get(&api_key_vault_key(group_id), cancel)
        .await
        .map_err(|e| e.to_string())?;
    let oauth_key = oauth_vault_key(group_id);
    let oauth_tokens = if helper
        .supports_model_oauth_cas(cancel)
        .await
        .unwrap_or(false)
    {
        helper
            .get_snapshot(&oauth_key, cancel)
            .await
            .map_err(|e| e.to_string())?
            .secret
    } else {
        helper
            .get(&oauth_key, cancel)
            .await
            .map_err(|e| e.to_string())?
    };
    Ok(GroupSecretSnapshot {
        api_key,
        oauth_tokens,
    })
}

async fn restore_group_secrets(
    helper: &HelperClient,
    group_id: &str,
    snap: &GroupSecretSnapshot,
) -> Result<(), String> {
    let cleanup = CancellationToken::new();
    write_verified_secret(
        helper,
        &api_key_vault_key(group_id),
        snap.api_key.as_ref().map(Secret::expose),
        &cleanup,
    )
    .await?;
    write_verified_secret(
        helper,
        &oauth_vault_key(group_id),
        snap.oauth_tokens.as_ref().map(Secret::expose),
        &cleanup,
    )
    .await?;
    Ok(())
}

pub(crate) async fn read_group_api_key(
    home: &Path,
    group_id: &str,
    cancel: &CancellationToken,
) -> Result<Option<Secret>, String> {
    if !valid_group_id(group_id) {
        return Err("model_credential_key_invalid".to_owned());
    }
    let helper =
        HelperClient::for_home(home).map_err(|_| "credential_helper_unavailable".to_owned())?;
    helper
        .get(&api_key_vault_key(group_id), cancel)
        .await
        .map_err(|e| match e {
            CredentialError::Cancelled => "CANCELLED".to_owned(),
            other => other.to_string(),
        })
}

fn sync_group_secret_metadata(items: &mut [Value], group_id: &str, patch: &Map<String, Value>) {
    for item in items.iter_mut() {
        if group_key(item) != group_id {
            continue;
        }
        if let Some(obj) = item.as_object_mut() {
            for (k, v) in patch {
                if v.is_null() {
                    obj.remove(k);
                } else {
                    obj.insert(k.clone(), v.clone());
                }
            }
        }
    }
}

fn apply_explicit_model_metadata_patch(item: &mut Map<String, Value>, patch: &Map<String, Value>) {
    let keep_manual_pricing = item.get("pricingSource").and_then(Value::as_str) == Some("manual")
        && patch.get("pricingSource").and_then(Value::as_str) != Some("manual");

    if let Some(v) = patch.get("modelLabel") {
        let label = v.as_str().map(str::trim).unwrap_or("");
        if !label.is_empty() {
            item.insert("modelLabel".into(), json!(label));
        } else {
            item.remove("modelLabel");
        }
    }
    if let Some(v) = patch.get("metadataSource") {
        let src = v.as_str().map(str::trim).unwrap_or("");
        if matches!(
            src,
            "remote" | "models.dev" | "builtin" | "local" | "manual"
        ) {
            item.insert("metadataSource".into(), json!(src));
        } else {
            item.remove("metadataSource");
        }
    }
    if !keep_manual_pricing && let Some(v) = patch.get("pricingSource") {
        let src = v.as_str().map(str::trim).unwrap_or("");
        if matches!(
            src,
            "manual" | "provider" | "models.dev-reference" | "gemini-official-reference"
        ) {
            item.insert("pricingSource".into(), json!(src));
        } else {
            item.remove("pricingSource");
        }
    }
    if let Some(v) = patch.get("metadataSyncedAt") {
        let ts = v.as_str().map(str::trim).unwrap_or("");
        if !ts.is_empty() {
            item.insert("metadataSyncedAt".into(), json!(ts));
        } else {
            item.remove("metadataSyncedAt");
        }
    }
    if let Some(v) = patch.get("reasoningEffortValues") {
        if let Some(arr) = v.as_array() {
            let values: Vec<Value> = arr
                .iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .map(Value::String)
                .collect();
            if !values.is_empty() {
                item.insert("reasoningEffortValues".into(), Value::Array(values));
            } else {
                item.remove("reasoningEffortValues");
            }
        } else {
            item.remove("reasoningEffortValues");
        }
    }

    for field in [
        "contextWindow",
        "maxOutputTokens",
        "inputPrice",
        "outputPrice",
        "cacheWritePrice",
        "cacheReadPrice",
        "currency",
        "longContextInputThreshold",
        "longContextInputPrice",
        "longContextOutputPrice",
        "longContextCacheReadPrice",
        "reasoningParamStyle",
        "reasoningDefaultEffort",
        "reasoningEffortMap",
        "supportsPromptCaching",
        "supportsVision",
        "supportsReasoning",
    ] {
        let Some(val) = patch.get(field) else {
            continue;
        };
        if keep_manual_pricing && MODEL_PRICE_FIELDS.contains(&field) {
            continue;
        }
        let clear = val.is_null()
            || matches!(val, Value::String(s) if s.is_empty())
            || (field == "currency" && !matches!(val.as_str(), Some("USD" | "CNY")));
        if clear {
            item.remove(field);
        } else {
            item.insert(field.into(), val.clone());
        }
    }
}

fn build_new_provider_item(
    input: &Value,
    existing_items: &[Value],
) -> Result<(Value, Option<String>), String> {
    if let Some(code) = retired_model_config_code(input) {
        return Err(code.to_owned());
    }
    let method = normalize_auth_method(input.get("authMethod").and_then(Value::as_str));
    let raw_channel_id = input
        .get("channelId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let provider_field = input
        .get("provider")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let channel_id = match method {
        "oauth_chatgpt" => "openai".to_owned(),
        "oauth_grok" => "grok".to_owned(),
        _ => raw_channel_id
            .map(|c| normalize_channel_id(c).to_owned())
            .unwrap_or_else(|| {
                infer_channel_id(&json!({
                    "provider": provider_field,
                    "authMethod": method,
                }))
            }),
    };
    let (default_base, default_model) = if raw_channel_id.is_some() {
        defaults_for_channel(&channel_id)
    } else {
        match provider_field {
            Some("openai") => ("https://api.openai.com/v1".to_owned(), "gpt-4o".to_owned()),
            Some("anthropic") => (
                "https://api.anthropic.com".to_owned(),
                "claude-sonnet-4-20250514".to_owned(),
            ),
            _ => defaults_for_channel(&channel_id),
        }
    };
    if let Some(custom) = input.get("customHeaders").filter(|v| !v.is_null()) {
        validate_custom_headers(custom)?;
    }

    let is_subscription = method == "oauth_chatgpt";
    let is_grok = method == "oauth_grok";
    let selected_model = input
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            if is_subscription {
                default_subscription_model().to_owned()
            } else {
                default_model
            }
        });
    if is_subscription && !valid_subscription_id(&selected_model) {
        return Err("model_selection_invalid".to_owned());
    }

    let metadata_source = input
        .get("metadataSource")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let discovered = is_subscription && matches!(metadata_source, Some("manual" | "remote"));
    let sub_meta = if discovered {
        Some(json!({
            "contextWindow": input.get("contextWindow"),
            "supportsReasoning": input.get("supportsReasoning"),
            "supportsVision": input.get("supportsVision"),
            "reasoningEffortLevels": input.get("reasoningEffortValues"),
        }))
    } else if is_subscription {
        subscription_model_metadata(&selected_model).cloned()
    } else {
        None
    };

    let base_url = if is_subscription {
        CHATGPT_SUBSCRIPTION_BASE_URL.to_owned()
    } else {
        input
            .get("baseUrl")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or(default_base)
    };
    let wire_override = if is_subscription || is_grok {
        None
    } else {
        input
            .get("wireOverride")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let api_key_str = if is_oauth_auth_method(method) {
        String::new()
    } else {
        input
            .get("apiKey")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };

    let sub_supports_prompt_caching = sub_meta.as_ref().map(|m| {
        m.get("supportsPromptCaching")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| m.get("cacheReadPrice").is_some_and(|v| !v.is_null()))
    });

    let mut resolve_cfg = json!({
        "channelId": channel_id,
        "authMethod": method,
        "baseUrl": base_url,
        "model": selected_model,
    });
    if let Some(wo) = &wire_override {
        resolve_cfg["wireOverride"] = json!(wo);
    }
    if is_subscription {
        resolve_cfg["supportsReasoning"] = json!(true);
        if let Some(c) = sub_supports_prompt_caching {
            resolve_cfg["supportsPromptCaching"] = json!(c);
        }
    } else {
        if let Some(v) = input.get("supportsReasoning").filter(|v| !v.is_null()) {
            resolve_cfg["supportsReasoning"] = v.clone();
        }
        if let Some(v) = input.get("supportsPromptCaching").filter(|v| !v.is_null()) {
            resolve_cfg["supportsPromptCaching"] = v.clone();
        }
    }
    for k in [
        "supportsVision",
        "reasoningParamStyle",
        "reasoningEffortMap",
        "reasoningEffortValues",
        "customHeaders",
    ] {
        if let Some(v) = input.get(k).filter(|v| !v.is_null()) {
            resolve_cfg[k] = v.clone();
        }
    }

    let resolved = resolve_channel_view(&resolve_cfg, &api_key_str)?;
    let new_id = Uuid::new_v4().to_string();
    let group_id = input
        .get("groupId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| new_id.clone());
    if !valid_group_id(&group_id) {
        return Err("model_credential_key_invalid".to_owned());
    }

    let name = if is_subscription {
        CHATGPT_SUBSCRIPTION_NAME.to_owned()
    } else if is_grok {
        input
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(GROK_OFFICIAL_NAME)
            .to_owned()
    } else {
        input
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or(provider_field)
            .unwrap_or("Untitled")
            .to_owned()
    };

    let now = now_iso();
    let mut item = Map::new();
    item.insert("id".into(), json!(new_id));
    item.insert("groupId".into(), json!(group_id));
    item.insert(
        "provider".into(),
        json!(legacy_provider_for_wire(&resolved.wire)),
    );
    item.insert("channelId".into(), json!(channel_id));
    if let Some(wo) = wire_override {
        item.insert("wireOverride".into(), json!(wo));
    }
    item.insert("authMethod".into(), json!(method));
    if let Some(tpl) = input
        .get("serviceTemplateId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| resolve_service_template_id(&channel_id, method))
    {
        item.insert("serviceTemplateId".into(), json!(tpl));
    }
    item.insert("configVersion".into(), json!(1));
    item.insert("connectionState".into(), json!("pending_verification"));
    item.insert("name".into(), json!(name));
    item.insert("baseUrl".into(), json!(base_url));
    item.insert("model".into(), json!(selected_model));
    if let Some(ml) = input
        .get("modelLabel")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        item.insert("modelLabel".into(), json!(ml));
    }
    if is_subscription && !discovered {
        item.insert("metadataSource".into(), json!("builtin"));
    } else if let Some(ms) = metadata_source {
        item.insert("metadataSource".into(), json!(ms));
    }
    if !is_subscription {
        if let Some(ps) = input
            .get("pricingSource")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            item.insert("pricingSource".into(), json!(ps));
        }
        if let Some(curr) = input.get("currency").and_then(Value::as_str)
            && matches!(curr, "USD" | "CNY")
        {
            item.insert("currency".into(), json!(curr));
        }
    }
    if is_subscription {
        item.insert("metadataSyncedAt".into(), json!(now));
    } else if let Some(ts) = input
        .get("metadataSyncedAt")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        item.insert("metadataSyncedAt".into(), json!(ts));
    }
    item.insert("apiKeyConfigured".into(), json!(false));
    item.insert("oauthConfigured".into(), json!(false));
    item.insert("enabled".into(), json!(true));
    item.insert("isDefault".into(), json!(existing_items.is_empty()));
    item.insert("createdAt".into(), json!(now));

    let norm_opt_vals = normalize_model_option_values(input.get("modelOptionValues"));
    let ctx_window = if is_subscription {
        resolve_subscription_context_window(sub_meta.as_ref(), norm_opt_vals.as_ref())
            .map(|v| json!(v))
    } else {
        input
            .get("contextWindow")
            .filter(|v| !v.is_null() && v.as_u64() != Some(0))
            .cloned()
    };
    if let Some(v) = ctx_window {
        item.insert("contextWindow".into(), v);
    }
    let max_out = if is_subscription {
        sub_meta
            .as_ref()
            .and_then(|m| m.get("maxOutputTokens"))
            .filter(|v| !v.is_null())
            .cloned()
    } else {
        input
            .get("maxOutputTokens")
            .filter(|v| !v.is_null() && v.as_u64() != Some(0))
            .cloned()
    };
    if let Some(v) = max_out {
        item.insert("maxOutputTokens".into(), v);
    }
    let opts_src = if is_subscription {
        sub_meta.as_ref().and_then(|m| m.get("modelOptions"))
    } else {
        input.get("modelOptions")
    };
    if let Some(opts) = normalize_model_options(opts_src) {
        item.insert("modelOptions".into(), opts);
    }
    if let Some(vals) = norm_opt_vals {
        item.insert("modelOptionValues".into(), vals);
    }
    for field in [
        "inputPrice",
        "outputPrice",
        "cacheReadPrice",
        "longContextInputThreshold",
        "longContextInputPrice",
        "longContextCacheReadPrice",
        "longContextOutputPrice",
    ] {
        let val = if is_subscription {
            sub_meta.as_ref().and_then(|m| m.get(field))
        } else {
            input.get(field)
        };
        if let Some(v) = val.filter(|v| !v.is_null()) {
            item.insert(field.into(), v.clone());
        }
    }
    if !is_subscription && let Some(v) = input.get("cacheWritePrice").filter(|v| !v.is_null()) {
        item.insert("cacheWritePrice".into(), v.clone());
    }
    let supports_vision = if is_subscription {
        sub_meta
            .as_ref()
            .and_then(|m| m.get("supportsVision"))
            .filter(|v| !v.is_null())
            .cloned()
    } else {
        input
            .get("supportsVision")
            .filter(|v| !v.is_null())
            .cloned()
    };
    if let Some(v) = supports_vision {
        item.insert("supportsVision".into(), v);
    }
    let supports_reasoning = if is_subscription {
        Some(
            sub_meta
                .as_ref()
                .and_then(|m| m.get("supportsReasoning"))
                .filter(|v| !v.is_null())
                .cloned()
                .unwrap_or_else(|| json!(true)),
        )
    } else {
        input
            .get("supportsReasoning")
            .filter(|v| !v.is_null())
            .cloned()
    };
    if let Some(v) = supports_reasoning {
        item.insert("supportsReasoning".into(), v);
    }
    let supports_cache = if is_subscription {
        sub_supports_prompt_caching.map(|b| json!(b))
    } else {
        input
            .get("supportsPromptCaching")
            .filter(|v| !v.is_null())
            .cloned()
    };
    if let Some(v) = supports_cache {
        item.insert("supportsPromptCaching".into(), v);
    }
    if let Some(v) = input
        .get("reasoningParamStyle")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        item.insert("reasoningParamStyle".into(), json!(v));
    }
    if let Some(v) = resolved.reasoning_effort_map {
        item.insert("reasoningEffortMap".into(), v);
    }
    if let Some(arr) = input.get("reasoningEffortValues").and_then(Value::as_array) {
        item.insert("reasoningEffortValues".into(), Value::Array(arr.clone()));
    }
    if let Some(levels) = sub_meta
        .as_ref()
        .and_then(|m| m.get("reasoningEffortLevels"))
        .and_then(Value::as_array)
    {
        item.insert("reasoningEffortLevels".into(), Value::Array(levels.clone()));
    } else if let Some(levels) = resolved.reasoning_effort_levels {
        item.insert("reasoningEffortLevels".into(), json!(levels));
    }
    if let Some(def) = input
        .get("reasoningDefaultEffort")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            sub_meta
                .as_ref()
                .and_then(|m| m.get("reasoningDefaultEffort"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .or(resolved.reasoning_default_effort)
    {
        item.insert("reasoningDefaultEffort".into(), json!(def));
    }
    if let Some(ch) = input.get("customHeaders").filter(|v| v.is_object()) {
        item.insert("customHeaders".into(), ch.clone());
    }

    let api_key_opt = (!is_oauth_auth_method(method)).then_some(api_key_str);
    Ok((Value::Object(item), api_key_opt))
}

pub async fn add_provider(
    home: &Path,
    input: &Value,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    if let Some(code) = retired_model_config_code(input) {
        return Err(code.to_owned());
    }
    let guard = super::transaction(home, cancel)
        .await
        .map_err(|e| e.code.to_owned())?;
    let expected = guard.snapshot().source_revision.clone();
    let normalized = normalize_document(guard.snapshot().value.clone())?;
    if let Some(gid) = input.get("groupId").and_then(Value::as_str)
        && let Some(code) = retired_binding_code_in(&normalized, gid)
    {
        let _ = guard.finish();
        return Err(code.to_owned());
    }

    let (mut item, api_key_opt) = build_new_provider_item(input, &normalized.items)?;
    let gid = group_key(&item);
    let mut items = normalized.items.clone();

    if let Some(existing) = items.iter().find(|c| group_key(c) == gid).cloned() {
        if let Some(obj) = item.as_object_mut() {
            obj.insert(
                "apiKeyConfigured".into(),
                json!(existing["apiKeyConfigured"].as_bool() == Some(true)),
            );
            if let Some(m) = existing.get("apiKeyMasked").filter(|v| !v.is_null()) {
                obj.insert("apiKeyMasked".into(), m.clone());
            }
            obj.insert(
                "oauthConfigured".into(),
                json!(existing["oauthConfigured"].as_bool() == Some(true)),
            );
            if let Some(e) = existing.get("oauthExpires").filter(|v| !v.is_null()) {
                obj.insert("oauthExpires".into(), e.clone());
            }
            if let Some(a) = existing.get("oauthAccountId").filter(|v| !v.is_null()) {
                obj.insert("oauthAccountId".into(), a.clone());
            }
        }
        items.push(item.clone());
        let doc = build_v2_document(&normalized, &items, None);
        guard
            .commit(&expected, &doc, None)
            .map_err(|e| format!("model_config_commit_failed:{e:?}"))?;
        return Ok(to_view(home, &item));
    }

    let stored_api_key = api_key_opt.unwrap_or_default();
    if let Some(obj) = item.as_object_mut() {
        obj.insert("apiKeyConfigured".into(), json!(!stored_api_key.is_empty()));
        if !stored_api_key.is_empty() {
            obj.insert("apiKeyMasked".into(), json!(mask_api_key(&stored_api_key)));
        }
    }
    items.push(item.clone());
    let doc = build_v2_document(&normalized, &items, None);

    // Only contact HelperClient if we are storing a non-empty key, or clearing a previous key.
    let mut touched_secret = false;
    let mut snapshot_opt = None;
    let helper_opt = if !stored_api_key.is_empty() {
        let helper =
            HelperClient::for_home(home).map_err(|_| "credential_helper_unavailable".to_owned())?;
        let snap = snapshot_group_secrets(&helper, &gid, cancel).await?;
        write_verified_secret(
            &helper,
            &api_key_vault_key(&gid),
            Some(&stored_api_key),
            cancel,
        )
        .await?;
        touched_secret = true;
        snapshot_opt = Some(snap);
        Some(helper)
    } else {
        None
    };

    match guard.commit(&expected, &doc, None) {
        Ok(_) => {
            if touched_secret {
                invalidate_account_usage_revision(home, &gid);
            }
            Ok(to_view(home, &item))
        }
        Err(StoreError::CommitUncertain) => Err("model_config_commit_unknown".to_owned()),
        Err(err) => {
            if let (Some(helper), Some(snap)) = (&helper_opt, &snapshot_opt) {
                let _ = restore_group_secrets(helper, &gid, snap).await;
            }
            Err(format!("model_config_commit_failed:{err:?}"))
        }
    }
}

pub struct EditCondition<'a> {
    pub scope: Uuid,
    pub group_id: &'a str,
    pub expected: &'a str,
}

/// A rename deliberately excludes the address. Other model/account identity
/// fields are part of both stamps. Selection is bound to the entire source.
fn edit_stamp(scope: Uuid, item: &Value, revision: &str, kind: &str) -> String {
    let mut identity = item.clone();
    let mut hash = Sha256::new()
        .chain_update(scope.as_bytes())
        .chain_update(kind);
    if kind == "complete" {
        hash.update(revision.as_bytes());
    } else if let Some(obj) = identity.as_object_mut() {
        obj.remove(if kind == "rename" { "baseUrl" } else { "name" });
    }
    identity.sort_all_objects();
    format!("{:x}", hash.chain_update(identity.to_string()).finalize())
}
impl EditCondition<'_> {
    fn verify(&self, item: &Value, revision: &str, kind: &str) -> Result<(), String> {
        if group_key(item) != self.group_id
            || self.expected != edit_stamp(self.scope, item, revision, kind)
        {
            return Err("MODEL_TARGET_CHANGED".into());
        }
        Ok(())
    }
}
/// Keep the configuration stable until a separate binding owner has committed.
/// No waiting for another model transaction and no credential discovery.
pub fn binding_guard(
    home: &Path,
    scope: Uuid,
    group: &str,
    entry: &str,
    expected: &str,
    key: &str,
) -> Result<peer_store::ModelConfigTransaction, &'static str> {
    let guard = ModelConfigStore::new(home)
        .begin(std::time::Duration::ZERO, None)
        .map_err(|_| "MODEL_CONFIG_UNAVAILABLE")?;
    let snapshot = guard.snapshot();
    let normalized =
        normalize_document(snapshot.value.clone()).map_err(|_| "MODEL_CONFIG_UNAVAILABLE")?;
    let mut matches = normalized.items.iter().filter(|m| {
        let slug = m["model"].as_str().unwrap_or("");
        !slug.trim().is_empty()
            && m["enabled"] != false
            && (m["id"] == key || format!("{}::{slug}", group_key(m)) == key)
    });
    let item = matches.next().ok_or("MODEL_TARGET_CHANGED")?;
    if matches.next().is_some() || item["id"] != entry {
        return Err("MODEL_TARGET_CHANGED");
    }
    EditCondition {
        scope,
        group_id: group,
        expected,
    }
    .verify(item, &snapshot.source_revision, "complete")
    .map_err(|_| "MODEL_TARGET_CHANGED")?;
    Ok(guard)
}
pub fn edit_directory(home: &Path, scope: Uuid) -> Result<(Value, String), String> {
    let snapshot = ModelConfigStore::new(home)
        .read()
        .map_err(|e| e.code().to_owned())?;
    let normalized = normalize_document(snapshot.value)?;
    let mut conditions = Map::new();
    for item in &normalized.items {
        let id = item["id"].as_str().ok_or("MODEL_TARGET_CHANGED")?;
        let stamp = |kind| edit_stamp(scope, item, &snapshot.source_revision, kind);
        if conditions.insert(id.into(),json!({"complete":stamp("complete"),"rename":stamp("rename"),"address":stamp("address")})).is_some(){
            return Err("MODEL_TARGET_CHANGED".into())
        }
    }
    Ok((
        json!({"providers":project_groups(home,&normalized)?,"conditions":conditions}),
        snapshot.source_revision,
    ))
}
pub async fn update_provider(
    home: &Path,
    id: &str,
    patch: &Value,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    update_provider_checked(home, id, patch, cancel, None).await
}
pub async fn update_provider_checked(
    home: &Path,
    id: &str,
    patch: &Value,
    cancel: &CancellationToken,
    condition: Option<EditCondition<'_>>,
) -> Result<Value, String> {
    if let Some(code) = retired_model_config_code(patch) {
        return Err(code.to_owned());
    }
    let patch_obj = patch
        .as_object()
        .ok_or_else(|| "patch must be an object".to_owned())?;

    let guard = super::transaction(home, cancel)
        .await
        .map_err(|e| e.code.to_owned())?;
    let expected = guard.snapshot().source_revision.clone();
    let normalized = normalize_document(guard.snapshot().value.clone())?;
    if let Some(code) = retired_binding_code_in(&normalized, id) {
        let _ = guard.finish();
        return Err(code.to_owned());
    }

    let mut items = normalized.items.clone();
    let idx = items
        .iter()
        .position(|i| i["id"].as_str() == Some(id))
        .ok_or_else(|| format!("Provider {id} not found"))?;
    if let Some(check) = condition {
        let kind = if patch_obj.len() == 1 && patch_obj.contains_key("name") {
            "rename"
        } else if patch_obj.len() == 1 && patch_obj.contains_key("baseUrl") {
            "address"
        } else {
            "complete"
        };
        check.verify(&items[idx], &expected, kind)?;
    }
    let mut item = items[idx].as_object().cloned().unwrap_or_default();
    let gid = group_key(&items[idx]);
    let prev_auth = normalize_auth_method(item.get("authMethod").and_then(Value::as_str));

    if let Some(auth_val) = patch_obj.get("authMethod") {
        let next_auth = normalize_auth_method(auth_val.as_str());
        item.insert("authMethod".into(), json!(next_auth));
    }
    let cur_auth = normalize_auth_method(item.get("authMethod").and_then(Value::as_str));
    let leaving_oauth = is_oauth_auth_method(prev_auth) && !is_oauth_auth_method(cur_auth);

    if let Some(prov) = patch_obj.get("provider") {
        item.insert("provider".into(), prov.clone());
        if !patch_obj.contains_key("channelId") {
            let inferred = infer_channel_id(&json!({
                "provider": prov,
                "authMethod": cur_auth,
            }));
            item.insert("channelId".into(), json!(inferred));
        }
    }
    if let Some(ch) = patch_obj.get("channelId") {
        item.insert("channelId".into(), ch.clone());
    }
    if let Some(wo) = patch_obj.get("wireOverride") {
        if wo.is_null() || wo.as_str().is_some_and(str::is_empty) {
            item.remove("wireOverride");
        } else {
            item.insert("wireOverride".into(), wo.clone());
        }
    }
    if let Some(name) = patch_obj.get("name") {
        item.insert("name".into(), name.clone());
    }
    if let Some(base) = patch_obj.get("baseUrl") {
        item.insert("baseUrl".into(), base.clone());
    }
    if let Some(model_val) = patch_obj.get("model") {
        let next_model = model_val.as_str().map(str::trim).unwrap_or("");
        if next_model.is_empty() {
            return Err("model is required".to_owned());
        }
        if cur_auth == "oauth_chatgpt" && !valid_subscription_id(next_model) {
            return Err("model_selection_invalid".to_owned());
        }
        if items.iter().any(|other| {
            other["id"].as_str() != Some(id)
                && group_key(other) == gid
                && other["model"].as_str().map(str::trim) == Some(next_model)
        }) {
            return Err(format!(
                "Model {next_model} already exists in provider group"
            ));
        }
        item.insert("model".into(), json!(next_model));
        item.remove("modelLabel");
    }

    apply_explicit_model_metadata_patch(&mut item, patch_obj);
    if let Some(opts) = patch_obj.get("modelOptions") {
        if let Some(norm) = normalize_model_options(Some(opts)) {
            item.insert("modelOptions".into(), norm);
        } else {
            item.remove("modelOptions");
        }
    }
    if let Some(vals) = patch_obj.get("modelOptionValues") {
        if let Some(norm) = normalize_model_option_values(Some(vals)) {
            item.insert("modelOptionValues".into(), norm);
        } else {
            item.remove("modelOptionValues");
        }
    }
    if let Some(enabled) = patch_obj.get("enabled") {
        item.insert("enabled".into(), enabled.clone());
    }
    if let Some(headers) = patch_obj.get("customHeaders") {
        if !headers.is_null() {
            validate_custom_headers(headers)?;
            item.insert("customHeaders".into(), headers.clone());
        } else {
            item.remove("customHeaders");
        }
        item.remove("customHeadersInvalid");
    }

    let api_key_patch = patch_obj
        .get("apiKey")
        .map(|v| v.as_str().unwrap_or("").to_owned());

    if cur_auth == "oauth_chatgpt" {
        item.insert("name".into(), json!(CHATGPT_SUBSCRIPTION_NAME));
        item.insert("baseUrl".into(), json!(CHATGPT_SUBSCRIPTION_BASE_URL));
        item.insert("channelId".into(), json!("openai"));
        item.remove("wireOverride");
        item.insert("provider".into(), json!("openai"));
        if item.get("metadataSource").and_then(Value::as_str) == Some("remote") {
            item.remove("modelOptions");
            item.remove("modelOptionValues");
            if let Some(arr) = patch_obj
                .get("reasoningEffortValues")
                .and_then(Value::as_array)
            {
                item.insert("reasoningEffortLevels".into(), Value::Array(arr.clone()));
            }
        } else {
            item.insert("supportsReasoning".into(), json!(true));
        }
        apply_subscription_model_metadata(&mut item);
    } else if cur_auth == "oauth_grok" {
        item.insert("name".into(), json!(GROK_OFFICIAL_NAME));
        item.insert("channelId".into(), json!("grok"));
        item.remove("wireOverride");
        item.insert("provider".into(), json!("openai"));
        item.insert("baseUrl".into(), json!(defaults_for_channel("grok").0));
        item.insert("supportsReasoning".into(), json!(true));
    }

    // Clear legacy inline secret markers when user explicitly supplies a new apiKey or leaves OAuth.
    if api_key_patch.is_some() {
        item.remove("apiKey");
    }
    if leaving_oauth {
        item.remove("oauthTokens");
    }

    items[idx] = Value::Object(item);

    if let Some(new_key) = &api_key_patch {
        let mut meta = Map::new();
        meta.insert("apiKeyConfigured".into(), json!(!new_key.is_empty()));
        if new_key.is_empty() {
            meta.insert("apiKeyMasked".into(), Value::Null);
        } else {
            meta.insert("apiKeyMasked".into(), json!(mask_api_key(new_key)));
        }
        sync_group_secret_metadata(&mut items, &gid, &meta);
    }
    if leaving_oauth {
        let mut meta = Map::new();
        meta.insert("oauthConfigured".into(), json!(false));
        meta.insert("oauthExpires".into(), Value::Null);
        meta.insert("oauthAccountId".into(), Value::Null);
        sync_group_secret_metadata(&mut items, &gid, &meta);
    }

    let has_cred = items[idx]["apiKeyConfigured"].as_bool() == Some(true)
        || items[idx]["oauthConfigured"].as_bool() == Some(true);
    let resolved = resolve_channel_view(&items[idx], if has_cred { "configured" } else { "" })?;
    if let Some(obj) = items[idx].as_object_mut() {
        obj.insert(
            "provider".into(),
            json!(legacy_provider_for_wire(&resolved.wire)),
        );
    }
    let updated_item = items[idx].clone();
    let doc = build_v2_document(&normalized, &items, None);

    let need_helper = api_key_patch.is_some() || leaving_oauth;
    let (helper_opt, snapshot_opt) = if need_helper {
        let helper =
            HelperClient::for_home(home).map_err(|_| "credential_helper_unavailable".to_owned())?;
        let snap = snapshot_group_secrets(&helper, &gid, cancel).await?;
        if let Some(new_key) = &api_key_patch {
            write_verified_secret(
                &helper,
                &api_key_vault_key(&gid),
                Some(new_key.as_str()),
                cancel,
            )
            .await?;
        }
        if leaving_oauth {
            write_verified_secret(&helper, &oauth_vault_key(&gid), None, cancel).await?;
        }
        (Some(helper), Some(snap))
    } else {
        (None, None)
    };

    match guard.commit(&expected, &doc, None) {
        Ok(_) => {
            if need_helper {
                invalidate_account_usage_revision(home, &gid);
            }
            if leaving_oauth {
                crate::subscription_catalog::clear(home, &gid);
            }
            Ok(to_view(home, &updated_item))
        }
        Err(StoreError::CommitUncertain) => Err("model_config_commit_unknown".to_owned()),
        Err(err) => {
            if let (Some(helper), Some(snap)) = (&helper_opt, &snapshot_opt) {
                let _ = restore_group_secrets(helper, &gid, snap).await;
            }
            Err(format!("model_config_commit_failed:{err:?}"))
        }
    }
}

pub async fn duplicate_provider(
    home: &Path,
    id: &str,
    cancel: &CancellationToken,
) -> Result<Vec<Value>, String> {
    let guard = super::transaction(home, cancel)
        .await
        .map_err(|e| e.code.to_owned())?;
    let expected = guard.snapshot().source_revision.clone();
    let normalized = normalize_document(guard.snapshot().value.clone())?;
    let mut items = normalized.items.clone();
    let source = items
        .iter()
        .find(|i| i["id"].as_str() == Some(id))
        .ok_or_else(|| format!("Provider {id} not found"))?
        .clone();
    let auth = source
        .get("authMethod")
        .and_then(Value::as_str)
        .unwrap_or("api_key");
    if is_oauth_auth_method(auth) {
        let _ = guard.finish();
        return Err("Subscription providers cannot be duplicated".to_owned());
    }

    let existing_names: Vec<String> = items
        .iter()
        .filter_map(|i| i["name"].as_str().map(str::to_owned))
        .collect();
    let copy_id = Uuid::new_v4().to_string();
    let mut copy = source.as_object().cloned().unwrap_or_default();
    copy.insert("id".into(), json!(copy_id));
    copy.insert("groupId".into(), json!(copy_id));
    copy.remove("spendBudget");
    copy.insert(
        "name".into(),
        json!(next_copy_name(
            source["name"].as_str().unwrap_or(""),
            &existing_names,
        )),
    );
    copy.insert("oauthConfigured".into(), json!(false));
    copy.remove("oauthExpires");
    copy.remove("oauthAccountId");
    copy.insert("isDefault".into(), json!(false));
    copy.insert("enabled".into(), json!(true));
    copy.insert("createdAt".into(), json!(now_iso()));

    let source_gid = group_key(&source);
    let mut helper_opt = None;
    let mut snap_opt = None;
    if source["apiKeyConfigured"].as_bool() == Some(true) {
        let helper =
            HelperClient::for_home(home).map_err(|_| "credential_helper_unavailable".to_owned())?;
        let source_key = helper
            .get(&api_key_vault_key(&source_gid), cancel)
            .await
            .map_err(|e| e.to_string())?;
        let snap = snapshot_group_secrets(&helper, &copy_id, cancel).await?;
        if let Some(secret) = &source_key {
            write_verified_secret(
                &helper,
                &api_key_vault_key(&copy_id),
                Some(secret.expose()),
                cancel,
            )
            .await?;
            copy.insert("apiKeyConfigured".into(), json!(true));
            copy.insert("apiKeyMasked".into(), json!(mask_api_key(secret.expose())));
        } else {
            copy.insert("apiKeyConfigured".into(), json!(false));
            copy.remove("apiKeyMasked");
        }
        helper_opt = Some(helper);
        snap_opt = Some(snap);
    } else {
        copy.insert("apiKeyConfigured".into(), json!(false));
        copy.remove("apiKeyMasked");
    }

    items.push(Value::Object(copy));
    let doc = build_v2_document(&normalized, &items, None);
    match guard.commit(&expected, &doc, None) {
        Ok(_) => Ok(items.iter().map(|i| to_view(home, i)).collect()),
        Err(StoreError::CommitUncertain) => Err("model_config_commit_unknown".to_owned()),
        Err(err) => {
            if let (Some(helper), Some(snap)) = (&helper_opt, &snap_opt) {
                let _ = restore_group_secrets(helper, &copy_id, snap).await;
            }
            Err(format!("model_config_commit_failed:{err:?}"))
        }
    }
}

pub async fn add_model(
    home: &Path,
    group_id: &str,
    patch: &Value,
    cancel: &CancellationToken,
) -> Result<Vec<Value>, String> {
    if group_id.trim().is_empty() {
        return Err("groupId is required".to_owned());
    }
    let model = patch
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if model.is_empty() {
        return Err("model is required".to_owned());
    }
    let raw = read_stored_raw(home)?;
    let normalized = normalize_document(raw)?;
    let source = normalized
        .items
        .iter()
        .find(|i| group_key(i) == group_id)
        .or_else(|| {
            normalized
                .channels
                .iter()
                .find(|c| group_key(c) == group_id)
        })
        .ok_or_else(|| format!("Provider group {group_id} not found"))?
        .clone();
    if normalized
        .items
        .iter()
        .any(|i| group_key(i) == group_id && i["model"].as_str() == Some(model))
    {
        return Err(format!("Model {model} already exists in provider group"));
    }

    let mut input = Map::new();
    input.insert("groupId".into(), json!(group_id));
    for key in ["provider", "channelId", "wireOverride", "baseUrl"] {
        if let Some(v) = source.get(key).filter(|v| !v.is_null()) {
            input.insert(key.into(), v.clone());
        }
    }
    input.insert(
        "authMethod".into(),
        json!(
            source
                .get("authMethod")
                .and_then(Value::as_str)
                .unwrap_or("api_key")
        ),
    );
    input.insert(
        "name".into(),
        patch
            .get("name")
            .filter(|v| v.as_str().is_some_and(|s| !s.is_empty()))
            .or_else(|| source.get("name"))
            .cloned()
            .unwrap_or_else(|| json!("Untitled")),
    );
    input.insert("model".into(), json!(model));
    for key in [
        "modelLabel",
        "metadataSource",
        "pricingSource",
        "currency",
        "metadataSyncedAt",
        "contextWindow",
        "maxOutputTokens",
        "modelOptions",
        "modelOptionValues",
        "longContextInputThreshold",
        "longContextInputPrice",
        "longContextCacheReadPrice",
        "longContextOutputPrice",
        "inputPrice",
        "outputPrice",
        "cacheWritePrice",
        "cacheReadPrice",
        "supportsVision",
        "supportsReasoning",
        "supportsPromptCaching",
        "reasoningParamStyle",
        "reasoningEffortMap",
        "reasoningEffortValues",
        "reasoningDefaultEffort",
    ] {
        if let Some(v) = patch.get(key).filter(|v| !v.is_null()) {
            input.insert(key.into(), v.clone());
        }
    }
    if let Some(ch) = patch
        .get("customHeaders")
        .or_else(|| source.get("customHeaders"))
        .filter(|v| !v.is_null())
    {
        input.insert("customHeaders".into(), ch.clone());
    }

    let _ = add_provider(home, &Value::Object(input), cancel).await?;
    list_providers(home)
}

pub async fn duplicate_model(
    home: &Path,
    id: &str,
    cancel: &CancellationToken,
) -> Result<Vec<Value>, String> {
    let raw = read_stored_raw(home)?;
    let normalized = normalize_document(raw)?;
    let source = normalized
        .items
        .iter()
        .find(|i| i["id"].as_str() == Some(id))
        .ok_or_else(|| format!("Provider {id} not found"))?;
    let gid = group_key(source);
    let siblings: Vec<&Value> = normalized
        .items
        .iter()
        .filter(|i| group_key(i) == gid)
        .collect();
    let sib_models: Vec<String> = siblings
        .iter()
        .filter_map(|s| s["model"].as_str().map(str::to_owned))
        .collect();
    let sib_names: Vec<String> = siblings
        .iter()
        .filter_map(|s| s["name"].as_str().map(str::to_owned))
        .collect();
    let sib_labels: Vec<String> = siblings
        .iter()
        .filter_map(|s| {
            s["modelLabel"]
                .as_str()
                .or_else(|| s["name"].as_str())
                .map(str::to_owned)
        })
        .collect();

    let model_id = next_copy_model_id(source["model"].as_str().unwrap_or(""), &sib_models);
    let src_name = source["name"]
        .as_str()
        .or_else(|| source["modelLabel"].as_str())
        .or_else(|| source["model"].as_str())
        .unwrap_or("model");
    let src_label = source["modelLabel"]
        .as_str()
        .or_else(|| source["name"].as_str())
        .or_else(|| source["model"].as_str())
        .unwrap_or("model");

    let mut patch = Map::new();
    patch.insert("model".into(), json!(model_id));
    patch.insert("name".into(), json!(next_copy_name(src_name, &sib_names)));
    patch.insert(
        "modelLabel".into(),
        json!(next_copy_name(src_label, &sib_labels)),
    );
    for key in [
        "contextWindow",
        "maxOutputTokens",
        "inputPrice",
        "outputPrice",
        "cacheWritePrice",
        "cacheReadPrice",
        "supportsVision",
        "supportsReasoning",
        "supportsPromptCaching",
        "reasoningParamStyle",
        "reasoningEffortMap",
        "modelOptions",
        "modelOptionValues",
        "metadataSource",
        "pricingSource",
        "currency",
        "metadataSyncedAt",
    ] {
        if let Some(v) = source.get(key).filter(|v| !v.is_null()) {
            patch.insert(key.into(), v.clone());
        }
    }
    add_model(home, &gid, &Value::Object(patch), cancel).await
}

pub async fn remove_provider(
    home: &Path,
    id: &str,
    cancel: &CancellationToken,
) -> Result<Vec<Value>, String> {
    let guard = super::transaction(home, cancel)
        .await
        .map_err(|e| e.code.to_owned())?;
    let expected = guard.snapshot().source_revision.clone();
    let normalized = normalize_document(guard.snapshot().value.clone())?;
    let removed_default = normalized
        .items
        .iter()
        .find(|i| i["id"].as_str() == Some(id))
        .is_some_and(|i| i["isDefault"].as_bool() == Some(true));
    let mut items: Vec<Value> = normalized
        .items
        .iter()
        .filter(|i| i["id"].as_str() != Some(id))
        .cloned()
        .collect();
    if removed_default
        && !items.is_empty()
        && let Some(first) = items[0].as_object_mut()
    {
        first.insert("isDefault".into(), json!(true));
    }
    // Keep channel & credentials even when the final model is removed.
    let doc = build_v2_document(&normalized, &items, None);
    guard
        .commit(&expected, &doc, None)
        .map_err(|e| format!("model_config_commit_failed:{e:?}"))?;
    Ok(items.iter().map(|i| to_view(home, i)).collect())
}

pub async fn remove_group(
    home: &Path,
    group_id: &str,
    cancel: &CancellationToken,
) -> Result<Vec<Value>, String> {
    let guard = super::transaction(home, cancel)
        .await
        .map_err(|e| e.code.to_owned())?;
    let expected = guard.snapshot().source_revision.clone();
    let normalized = normalize_document(guard.snapshot().value.clone())?;
    if let Some(code) = retired_binding_code_in(&normalized, group_id) {
        let _ = guard.finish();
        return Err(code.to_owned());
    }

    let had_default = normalized
        .items
        .iter()
        .any(|i| group_key(i) == group_id && i["isDefault"].as_bool() == Some(true));
    let mut items: Vec<Value> = normalized
        .items
        .iter()
        .filter(|i| group_key(i) != group_id)
        .cloned()
        .collect();
    if had_default
        && !items.is_empty()
        && let Some(first) = items[0].as_object_mut()
    {
        first.insert("isDefault".into(), json!(true));
    }
    let channel = normalized
        .channels
        .iter()
        .find(|c| group_key(c) == group_id)
        .cloned();
    let Some(channel) = channel else {
        let doc = build_v2_document(&normalized, &items, None);
        guard
            .commit(&expected, &doc, None)
            .map_err(|e| format!("model_config_commit_failed:{e:?}"))?;
        return Ok(items.iter().map(|i| to_view(home, i)).collect());
    };

    let remaining_channels: Vec<Value> = normalized
        .channels
        .iter()
        .filter(|c| group_key(c) != group_id)
        .cloned()
        .collect();
    let doc = build_v2_document(&normalized, &items, Some(&remaining_channels));

    let had_secrets = channel["apiKeyConfigured"].as_bool() == Some(true)
        || channel["oauthConfigured"].as_bool() == Some(true);
    let (helper_opt, snap_opt) = if had_secrets && valid_group_id(group_id) {
        match HelperClient::for_home(home) {
            Ok(helper) => {
                let snap = snapshot_group_secrets(&helper, group_id, cancel).await?;
                write_verified_secret(&helper, &api_key_vault_key(group_id), None, cancel).await?;
                write_verified_secret(&helper, &oauth_vault_key(group_id), None, cancel).await?;
                (Some(helper), Some(snap))
            }
            Err(_) => (None, None),
        }
    } else {
        (None, None)
    };

    match guard.commit(&expected, &doc, None) {
        Ok(_) => {
            invalidate_account_usage_revision(home, group_id);
            crate::subscription_catalog::clear(home, group_id);
            Ok(items.iter().map(|i| to_view(home, i)).collect())
        }
        Err(StoreError::CommitUncertain) => Err("model_config_commit_unknown".to_owned()),
        Err(err) => {
            if let (Some(helper), Some(snap)) = (&helper_opt, &snap_opt) {
                let _ = restore_group_secrets(helper, group_id, snap).await;
            }
            Err(format!("model_config_commit_failed:{err:?}"))
        }
    }
}

pub async fn set_default(
    home: &Path,
    id: &str,
    cancel: &CancellationToken,
) -> Result<Vec<Value>, String> {
    set_default_checked(home, id, cancel, None).await
}
pub async fn set_default_checked(
    home: &Path,
    id: &str,
    cancel: &CancellationToken,
    condition: Option<EditCondition<'_>>,
) -> Result<Vec<Value>, String> {
    let guard = super::transaction(home, cancel)
        .await
        .map_err(|e| e.code.to_owned())?;
    let expected = guard.snapshot().source_revision.clone();
    let normalized = normalize_document(guard.snapshot().value.clone())?;
    let mut items = normalized.items.clone();
    {
        let mut matches = items.iter().filter(|i| i["id"].as_str() == Some(id));
        let target = matches.next().ok_or("MODEL_TARGET_CHANGED")?;
        if matches.next().is_some()
            || target["enabled"] == false
            || target["model"].as_str().is_none_or(|m| m.trim().is_empty())
            || retired_binding_code_in(&normalized, id).is_some()
        {
            return Err("MODEL_TARGET_CHANGED".into());
        }
        if let Some(check) = condition {
            check.verify(target, &expected, "complete")?;
        }
        let auth = target
            .get("authMethod")
            .and_then(Value::as_str)
            .unwrap_or("api_key");
        if is_oauth_auth_method(auth) {
            let status = derive_oauth_status(target, now_ms())
                .and_then(|s| s["status"].as_str().map(str::to_owned));
            if status.as_deref() != Some("connected") {
                let _ = guard.finish();
                return Err("OAUTH_SESSION_NOT_CONNECTED".to_owned());
            }
        }
    }
    for item in &mut items {
        let is_target = item["id"].as_str() == Some(id);
        if let Some(obj) = item.as_object_mut() {
            obj.insert("isDefault".into(), json!(is_target));
        }
    }
    let doc = build_v2_document(&normalized, &items, None);
    guard
        .commit(&expected, &doc, None)
        .map_err(|e| format!("model_config_commit_failed:{e:?}"))?;
    Ok(items.iter().map(|i| to_view(home, i)).collect())
}

/// Atomically persist an interactive OAuth login result (either updating an existing provider
/// or creating a brand-new provider from `draft` ONLY after OAuth token exchange succeeded).
pub(crate) async fn commit_oauth_login(
    home: &Path,
    existing_id: Option<&str>,
    draft: Option<&Value>,
    auth_method: &str,
    token: &Token,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let serialized = token.serialize().map_err(|e| e.code.to_owned())?;
    let guard = super::transaction(home, cancel)
        .await
        .map_err(|e| e.code.to_owned())?;
    let expected = guard.snapshot().source_revision.clone();
    let normalized = normalize_document(guard.snapshot().value.clone())?;
    let mut items = normalized.items.clone();

    let (target_id, group_id) = if let Some(id) = existing_id {
        let entry = items
            .iter()
            .find(|i| i["id"].as_str() == Some(id))
            .ok_or_else(|| format!("Provider {id} not found"))?;
        (id.to_owned(), group_key(entry))
    } else {
        let mut draft_obj = draft
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        draft_obj.insert("authMethod".into(), json!(auth_method));
        let (new_item, _) = build_new_provider_item(&Value::Object(draft_obj), &items)?;
        let id = new_item["id"].as_str().unwrap_or_default().to_owned();
        let gid = group_key(&new_item);
        items.push(new_item);
        (id, gid)
    };

    let mut meta = Map::new();
    meta.insert("oauthConfigured".into(), json!(true));
    if let Some(exp) = token.expires() {
        meta.insert("oauthExpires".into(), json!(exp));
    } else {
        meta.insert("oauthExpires".into(), Value::Null);
    }
    if let Some(acc) = token.text("accountId") {
        meta.insert("oauthAccountId".into(), json!(acc));
    } else {
        meta.insert("oauthAccountId".into(), Value::Null);
    }
    sync_group_secret_metadata(&mut items, &group_id, &meta);

    let doc = build_v2_document(&normalized, &items, None);
    let helper =
        HelperClient::for_home(home).map_err(|_| "credential_helper_unavailable".to_owned())?;
    let snap = snapshot_group_secrets(&helper, &group_id, cancel).await?;
    write_verified_secret(
        &helper,
        &oauth_vault_key(&group_id),
        Some(&serialized),
        cancel,
    )
    .await?;

    match guard.commit(&expected, &doc, None) {
        Ok(_) => {
            invalidate_account_usage_revision(home, &group_id);
            crate::subscription_catalog::clear(home, &group_id);
            let target = items
                .iter()
                .find(|i| i["id"].as_str() == Some(&target_id))
                .cloned()
                .ok_or_else(|| format!("Provider {target_id} not found"))?;
            Ok(to_view(home, &target))
        }
        Err(StoreError::CommitUncertain) => Err("model_config_commit_unknown".to_owned()),
        Err(err) => {
            let _ = restore_group_secrets(&helper, &group_id, &snap).await;
            Err(format!("model_config_commit_failed:{err:?}"))
        }
    }
}

/// Persist diagnostic fields from a connectivity check if the provider entry hasn't changed.
pub(crate) async fn persist_test_diagnostic(
    home: &Path,
    id: &str,
    expected_item: &Value,
    result: &Value,
    cancel: &CancellationToken,
) {
    let Ok(guard) = super::transaction(home, cancel).await else {
        return;
    };
    let expected_rev = guard.snapshot().source_revision.clone();
    let Ok(normalized) = normalize_document(guard.snapshot().value.clone()) else {
        let _ = guard.finish();
        return;
    };
    let mut items = normalized.items.clone();
    let Some(next) = items
        .iter_mut()
        .find(|entry| entry["id"].as_str() == Some(id))
    else {
        let _ = guard.finish();
        return;
    };
    if *next != *expected_item {
        let _ = guard.finish();
        return;
    }
    if let Some(obj) = next.as_object_mut() {
        let now = now_iso();
        obj.insert("lastCheckedAt".into(), json!(now));
        if let Some(diag) = result.get("diagnostic") {
            obj.insert("lastDiagnostic".into(), diag.clone());
        }
        if let Some(cat) = result.get("errorCategory").filter(|v| !v.is_null()) {
            obj.insert("lastErrorCategory".into(), cat.clone());
        } else {
            obj.remove("lastErrorCategory");
        }
        if let Some(cs) = result.get("connectionState").filter(|v| !v.is_null()) {
            obj.insert("connectionState".into(), cs.clone());
        }
        if let Some(csr) = result.get("connectionStateReason").filter(|v| !v.is_null()) {
            obj.insert("connectionStateReason".into(), csr.clone());
        }
        if result["success"].as_bool() == Some(true) {
            obj.insert("lastSuccessAt".into(), json!(now));
        }
        let ver = obj
            .get("configVersion")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        obj.insert(
            "configVersion".into(),
            json!(if ver == 0 { 1 } else { ver }),
        );
    }
    let doc = build_v2_document(&normalized, &items, None);
    let _ = guard.commit(&expected_rev, &doc, None);
}

/// Apply pricing/capability backfill patches under a single guarded transaction.
pub(crate) async fn commit_backfill_items(
    home: &Path,
    updater: impl Fn(&Value) -> (Value, bool),
    cancel: &CancellationToken,
) -> Result<(usize, usize), String> {
    let guard = super::transaction(home, cancel)
        .await
        .map_err(|e| e.code.to_owned())?;
    let expected = guard.snapshot().source_revision.clone();
    let normalized = normalize_document(guard.snapshot().value.clone())?;
    let examined = normalized.items.len();
    let mut updated = 0usize;
    let next_items: Vec<Value> = normalized
        .items
        .iter()
        .map(|item| {
            let (filled, changed) = updater(item);
            if changed {
                updated += 1;
            }
            filled
        })
        .collect();
    if updated == 0 {
        let _ = guard.finish();
        return Ok((0, examined));
    }
    let doc = build_v2_document(&normalized, &next_items, None);
    guard
        .commit(&expected, &doc, None)
        .map_err(|e| format!("model_config_commit_failed:{e:?}"))?;
    Ok((updated, examined))
}

#[cfg(test)]
mod default_target_tests {
    use super::*;

    #[test]
    fn edit_conditions_ignore_only_key_order_and_the_unedited_sibling() {
        let scope = Uuid::new_v4();
        let v = json!({"id":"Y","groupId":"X","name":"Old","baseUrl":"https://old.invalid","authMethod":"api_key","enabled":true,"account":"a","metadata":{"a":1,"b":[{"i":1,"j":2},3]}});
        let original = v.to_string();
        let reordered = json!({"metadata":{"b":[{"j":2,"i":1},3],"a":1},"account":"a","enabled":true,"authMethod":"api_key","baseUrl":"https://old.invalid","name":"Old","groupId":"X","id":"Y"});
        let stamp = |item: &Value, kind| edit_stamp(scope, item, "source-1", kind);
        for kind in ["rename", "address"] {
            let expected = stamp(&v, kind);
            assert_eq!(stamp(&reordered, kind), expected);
            assert_ne!(edit_stamp(Uuid::new_v4(), &v, "source-1", kind), expected);
            for (key, value) in [
                ("groupId", json!("Z")),
                ("id", json!("X")),
                ("account", json!("b")),
                ("authMethod", json!("other")),
                ("enabled", json!(false)),
                ("extra", Value::Null),
                ("name", json!("New")),
                ("baseUrl", json!("https://new.invalid")),
            ] {
                let mut changed = v.clone();
                changed[key] = value;
                assert_eq!(
                    stamp(&changed, kind) == expected,
                    matches!((kind, key), ("rename", "baseUrl") | ("address", "name")),
                    "{kind}/{key}"
                );
            }
            let mut changed = v.clone();
            changed["metadata"]["b"].as_array_mut().unwrap().reverse();
            assert_ne!(stamp(&changed, kind), expected);
        }
        assert_ne!(
            edit_stamp(scope, &v, "source-2", "complete"),
            stamp(&v, "complete")
        );
        assert_eq!(v.to_string(), original);
    }

    #[tokio::test]
    async fn missing_default_target_is_a_zero_write_error() {
        let root = tempfile::tempdir().unwrap();
        let cancel = CancellationToken::new();
        let before = super::super::transaction(root.path(), &cancel)
            .await
            .unwrap();
        let revision = before.snapshot().source_revision.clone();
        before.finish().unwrap();
        assert!(set_default(root.path(), "removed", &cancel).await.is_err());
        let after = super::super::transaction(root.path(), &cancel)
            .await
            .unwrap();
        assert_eq!(revision, after.snapshot().source_revision);
        after.finish().unwrap();
    }
}

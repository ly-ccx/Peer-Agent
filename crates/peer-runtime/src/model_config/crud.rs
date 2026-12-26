//! Compatibility projection and selection fences for `llm-providers.json`.
//!
//! Read paths (`list_providers`, `list_groups`) are 100% lock-free snapshots so
//! concurrent UI polling can never trigger `model_config_lock_busy` write-lock storms.
//! Conditional directory edits operate on the raw document in `directory`.
use super::catalog_data::{
    DEEPSEEK_ANTHROPIC_BASE_URL, GROK_OFFICIAL_NAME, default_subscription_model, infer_channel_id,
    is_oauth_auth_method, resolve_channel_view, resolve_service_template_id,
    resolve_subscription_context_window, retired_model_config_code, sort_reasoning_efforts,
    subscription_catalog_entries, subscription_model_metadata, validate_custom_headers,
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

// Pre-v1 calls have no recoverable menu identity or credential ownership.
// Keep the old signatures as explicit refusals for callers migrating to v1.
pub async fn add_provider(
    _home: &Path,
    _input: &Value,
    _cancel: &CancellationToken,
) -> Result<Value, String> {
    Err("DIRECTORY_ISOLATION_REQUIRED".into())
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
    // Effective duplicate HTTP names are joined in insertion order. Keep
    // that order and signed numeric spelling separate from ordinary objects.
    if let Some(headers) = identity.get("customHeaders") {
        hash.update(headers.to_string().as_bytes());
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
    _home: &Path,
    _id: &str,
    _patch: &Value,
    _cancel: &CancellationToken,
) -> Result<Value, String> {
    Err("CONDITIONAL_EDIT_REQUIRED".into())
}
pub async fn update_provider_checked(
    _home: &Path,
    _id: &str,
    _patch: &Value,
    _cancel: &CancellationToken,
    _condition: Option<EditCondition<'_>>,
) -> Result<Value, String> {
    Err("CONDITIONAL_EDIT_REQUIRED".into())
}
pub async fn duplicate_provider(
    _home: &Path,
    _id: &str,
    _cancel: &CancellationToken,
) -> Result<Vec<Value>, String> {
    Err("CONDITIONAL_EDIT_REQUIRED".into())
}
pub async fn add_model(
    _home: &Path,
    _group_id: &str,
    _patch: &Value,
    _cancel: &CancellationToken,
) -> Result<Vec<Value>, String> {
    Err("CONDITIONAL_EDIT_REQUIRED".into())
}
pub async fn duplicate_model(
    _home: &Path,
    _id: &str,
    _cancel: &CancellationToken,
) -> Result<Vec<Value>, String> {
    Err("CONDITIONAL_EDIT_REQUIRED".into())
}
pub async fn remove_provider(
    _home: &Path,
    _id: &str,
    _cancel: &CancellationToken,
) -> Result<Vec<Value>, String> {
    Err("CONDITIONAL_EDIT_REQUIRED".into())
}
pub async fn remove_group(
    _home: &Path,
    _group_id: &str,
    _cancel: &CancellationToken,
) -> Result<Vec<Value>, String> {
    Err("CONDITIONAL_EDIT_REQUIRED".into())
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
    super::require_direct_writer().map_err(|e| e.code.to_owned())?;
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

// An OAuth CAS cannot prove safe creation, deletion or rollback of an
// unrelated API key. Never exchange an interactive token for this adapter.
pub(crate) async fn commit_oauth_login(
    _home: &Path,
    _existing_id: Option<&str>,
    _draft: Option<&Value>,
    _auth_method: &str,
    _token: &Token,
    _cancel: &CancellationToken,
) -> Result<Value, String> {
    Err("DIRECTORY_ISOLATION_REQUIRED".into())
}

/// Apply pricing/capability backfill patches under a single guarded transaction.
pub(crate) async fn commit_backfill_items(
    home: &Path,
    updater: impl Fn(&Value) -> (Value, bool),
    cancel: &CancellationToken,
) -> Result<(usize, usize), String> {
    super::require_direct_writer().map_err(|e| e.code.to_owned())?;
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

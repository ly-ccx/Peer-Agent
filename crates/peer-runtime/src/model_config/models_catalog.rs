//! Dynamic model catalog discovery (`llm:models:list` / `llm:models:fetch`) and
//! `models.dev` reference pricing & capability enrichment / background backfill.
//!
//! Never hardcodes model lists for API-key or Grok providers: models are always
//! fetched dynamically from the provider's remote `/models` endpoint (or delegated
//! to the existing ChatGPT subscription catalog module for `oauth_chatgpt`).
use super::{
    catalog_data::{
        DEEPSEEK_ANTHROPIC_BASE_URL, DEEPSEEK_OPENAI_BASE_URL, GROK_SUBSCRIPTION_BASE_URL,
        resolve_channel_view, resolve_model_catalog_request_config, retired_model_config_code,
    },
    crud::{group_key, now_iso, now_ms, read_group_api_key, read_normalized_items},
};
use crate::{
    CancellationToken, model::grok::Compatibility as GrokCompatibility, model_config::ModelBinding,
    model_oauth::ModelOAuth, network::Network,
};
use peer_protocol::{JsonLimits, decode_json_bounded};
use regex::Regex;
use reqwest::{
    Url,
    header::{HeaderMap, HeaderName, HeaderValue},
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{
    collections::{HashMap, HashSet},
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, OnceLock},
    time::Duration,
};

const MODELS_DEV_URL: &str = "https://models.dev/api.json";
const DEFAULT_CACHE_TTL_MS: u64 = 24 * 60 * 60 * 1000;
const DEFAULT_MISS_REFRESH_COOLDOWN_MS: u64 = 10 * 60 * 1000;
const MODELS_DEV_TIMEOUT: Duration = Duration::from_secs(5);
const CATALOG_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_CATALOG_BODY_BYTES: usize = 8 * 1024 * 1024;
const MAX_MODELS_DEV_BODY_BYTES: usize = 24 * 1024 * 1024;
const DISK_CACHE_SCHEMA_VERSION: u64 = 1;

const PRICING_FIELDS: &[&str] = &[
    "inputPrice",
    "outputPrice",
    "cacheReadPrice",
    "cacheWritePrice",
];

const CAPABILITY_FIELDS: &[&str] = &[
    "supportsVision",
    "supportsReasoning",
    "contextWindow",
    "maxOutputTokens",
];

const DOMESTIC_CATALOGS: &[(&str, &str)] = &[
    ("https://api.deepseek.com", "deepseek"),
    ("https://open.bigmodel.cn", "zhipuai"),
    ("https://api.moonshot.cn", "moonshotai-cn"),
    ("https://api.kimi.com", "moonshotai-cn"),
    ("https://dashscope.aliyuncs.com", "alibaba-cn"),
];

const DIRECT_CATALOGS: &[(&str, &str)] = &[
    ("https://api.deepseek.com", "deepseek"),
    ("https://open.bigmodel.cn", "zhipuai"),
    ("https://api.moonshot.cn", "moonshotai-cn"),
    ("https://api.kimi.com", "moonshotai-cn"),
    ("https://dashscope.aliyuncs.com", "alibaba-cn"),
    ("https://api.openai.com", "openai"),
    ("https://api.anthropic.com", "anthropic"),
    ("https://generativelanguage.googleapis.com", "google"),
    ("https://openrouter.ai", "openrouter"),
    ("https://api.x.ai", "xai"),
    ("https://api.z.ai", "zai"),
    ("https://api.moonshot.ai", "moonshotai"),
    ("https://dashscope-intl.aliyuncs.com", "alibaba"),
];

const GENERIC_PROVIDERS: &[&str] = &[
    "openai",
    "anthropic",
    "google",
    "xai",
    "zai",
    "moonshotai",
    "alibaba",
];

static NON_CHAT_MODEL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)embedding|whisper|tts|dall-?e|image|vision-encoder|moderation|audio|realtime|transcribe|speech|rerank|guard|stable-?diffusion|clip|bge|reranker")
        .expect("non-chat regex")
});

#[derive(Clone, Debug, Default)]
pub(crate) struct RegistryEntry {
    pub id: String,
    pub label: String,
    pub context_window: Option<u64>,
    pub max_output_tokens: Option<u64>,
    pub supports_vision: Option<bool>,
    pub supports_reasoning: Option<bool>,
    pub reasoning_effort_values: Option<Vec<String>>,
    pub input_price: Option<f64>,
    pub output_price: Option<f64>,
    pub cache_read_price: Option<f64>,
    pub cache_write_price: Option<f64>,
    pub currency: Option<String>,
}

impl RegistryEntry {
    fn has_any_pricing(&self) -> bool {
        self.input_price.is_some()
            || self.output_price.is_some()
            || self.cache_read_price.is_some()
            || self.cache_write_price.is_some()
    }

    fn without_pricing(&self) -> Self {
        let mut next = self.clone();
        next.input_price = None;
        next.output_price = None;
        next.cache_read_price = None;
        next.cache_write_price = None;
        next.currency = None;
        next
    }
}

#[derive(Clone, Default)]
pub(crate) struct RegistryIndex {
    entries: HashMap<String, RegistryEntry>,
    scoped_domestic: bool,
}

struct CachedRegistry {
    index: Arc<RegistryIndex>,
    fetched_at: u64,
}

static REGISTRY_CACHE: LazyLock<Mutex<HashMap<String, CachedRegistry>>> =
    LazyLock::new(Default::default);
static LAST_REMOTE_FETCH: LazyLock<Mutex<HashMap<String, u64>>> = LazyLock::new(Default::default);
static REGISTRY_INFLIGHT: LazyLock<tokio::sync::Mutex<()>> =
    LazyLock::new(|| tokio::sync::Mutex::new(()));

fn is_domestic_provider(id: &str) -> bool {
    DOMESTIC_CATALOGS.iter().any(|(_, p)| *p == id)
}

fn is_generic_provider(id: &str) -> bool {
    GENERIC_PROVIDERS.contains(&id)
}

fn has_domestic_prefix(key: &str) -> bool {
    key.split_once('/')
        .is_some_and(|(prefix, _)| is_domestic_provider(&prefix.to_ascii_lowercase()))
}

fn catalog_provider(base_url: Option<&str>) -> Option<&'static str> {
    let raw = base_url?.trim();
    if raw.is_empty() {
        return None;
    }
    let origin = Url::parse(raw).ok()?.origin().ascii_serialization();
    DIRECT_CATALOGS
        .iter()
        .find(|(o, _)| *o == origin)
        .map(|(_, p)| *p)
}

fn canonicalize_model_id(value: &str) -> String {
    value
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect()
}

fn finite_nonneg_f64(value: Option<&Value>) -> Option<f64> {
    let n = match value? {
        Value::Number(num) => num.as_f64()?,
        Value::String(s) => s.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    (n.is_finite() && n >= 0.0).then_some(n)
}

fn finite_nonneg_u64(value: Option<&Value>) -> Option<u64> {
    match value? {
        Value::Number(num) => num.as_u64().or_else(|| {
            let f = num.as_f64()?;
            (f.is_finite() && f >= 0.0).then_some(f.round() as u64)
        }),
        Value::String(s) => s.trim().parse::<u64>().ok(),
        _ => None,
    }
}

fn reasoning_effort_values_from_options(options: Option<&Value>) -> Option<Vec<String>> {
    let arr = options?.as_array()?;
    for option in arr {
        if option.get("type").and_then(Value::as_str) != Some("effort") {
            continue;
        }
        let values: Vec<String> = option
            .get("values")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        if !values.is_empty() {
            return Some(values);
        }
    }
    None
}

fn index_entry(map: &mut HashMap<String, RegistryEntry>, key: &str, entry: &RegistryEntry) {
    let exact = key.trim();
    if !exact.is_empty() && !map.contains_key(exact) {
        map.insert(exact.to_owned(), entry.clone());
    }
    let canonical = canonicalize_model_id(key);
    if !canonical.is_empty() && !map.contains_key(&canonical) {
        map.insert(canonical, entry.clone());
    }
}

#[derive(Deserialize)]
struct BundledCatalog {
    #[serde(rename = "catalogVersion")]
    catalog_version: String,
    models: Vec<Value>,
}

fn rate_from_bundled(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::String(s) => s
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite() && *n >= 0.0),
        Value::Number(n) => n.as_f64().filter(|v| v.is_finite() && *v >= 0.0),
        Value::Object(obj) => rate_from_bundled(obj.get("base")),
        _ => None,
    }
}

fn offline_registry() -> &'static Arc<RegistryIndex> {
    static BUNDLED: OnceLock<Arc<RegistryIndex>> = OnceLock::new();
    BUNDLED.get_or_init(|| {
        let parsed: BundledCatalog = serde_json::from_str(include_str!(
            "../../../../packages/protocol/src/model-pricing-catalog.json"
        ))
        .expect("bundled model pricing catalog");
        let date = parsed
            .catalog_version
            .get(..10)
            .unwrap_or(&parsed.catalog_version);
        let mut entries = HashMap::new();
        for row in &parsed.models {
            let Some(id) = row.get("id").and_then(Value::as_str).map(str::trim) else {
                continue;
            };
            let Some(provider) = row.get("provider").and_then(Value::as_str).map(str::trim) else {
                continue;
            };
            if id.is_empty() || provider.is_empty() {
                continue;
            }
            let cny = row.get("cny").and_then(Value::as_array).and_then(|arr| {
                arr.iter().rev().find(|rule| {
                    let from = rule
                        .get("effectiveFrom")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let until = rule.get("effectiveUntil").and_then(Value::as_str);
                    from <= date && until.is_none_or(|u| date < u)
                })
            });
            let prices = cny
                .and_then(|r| r.get("rates"))
                .or_else(|| row.get("reference"));
            let effort = row.get("effort").and_then(Value::as_array).map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            });
            let entry = RegistryEntry {
                id: id.to_owned(),
                label: row
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(id)
                    .to_owned(),
                context_window: finite_nonneg_u64(row.get("context")),
                max_output_tokens: finite_nonneg_u64(row.get("maxOutput")),
                supports_vision: row.get("vision").and_then(Value::as_bool),
                supports_reasoning: row.get("reasoning").and_then(Value::as_bool),
                reasoning_effort_values: effort.filter(|v| !v.is_empty()),
                input_price: rate_from_bundled(prices.and_then(|p| p.get("input"))),
                output_price: rate_from_bundled(prices.and_then(|p| p.get("output"))),
                cache_read_price: rate_from_bundled(prices.and_then(|p| p.get("cacheRead"))),
                cache_write_price: rate_from_bundled(prices.and_then(|p| p.get("cacheWrite"))),
                currency: cny
                    .and_then(|r| r.get("currency"))
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            };
            index_entry(&mut entries, &format!("{provider}/{id}"), &entry);
            if is_generic_provider(provider) {
                index_entry(&mut entries, id, &entry);
            }
        }
        Arc::new(RegistryIndex {
            entries,
            scoped_domestic: true,
        })
    })
}

fn normalize_models_dev_entry(raw: &Value) -> Option<RegistryEntry> {
    let obj = raw.as_object()?;
    let id = obj.get("id")?.as_str()?.trim();
    if id.is_empty() {
        return None;
    }
    let input_modalities = obj
        .get("modalities")
        .and_then(|m| m.get("input"))
        .and_then(Value::as_array);
    let supports_vision = input_modalities.map(|arr| {
        arr.iter()
            .any(|v| v.as_str().is_some_and(|s| s.eq_ignore_ascii_case("image")))
    });
    let label = obj
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(id)
        .to_owned();
    let limit = obj.get("limit");
    let cost = obj.get("cost");
    Some(RegistryEntry {
        id: id.to_owned(),
        label,
        context_window: finite_nonneg_u64(limit.and_then(|l| l.get("context"))),
        max_output_tokens: finite_nonneg_u64(limit.and_then(|l| l.get("output"))),
        supports_vision,
        supports_reasoning: obj.get("reasoning").and_then(Value::as_bool),
        reasoning_effort_values: reasoning_effort_values_from_options(obj.get("reasoning_options")),
        input_price: finite_nonneg_f64(cost.and_then(|c| c.get("input"))),
        output_price: finite_nonneg_f64(cost.and_then(|c| c.get("output"))),
        cache_read_price: finite_nonneg_f64(cost.and_then(|c| c.get("cache_read"))),
        cache_write_price: finite_nonneg_f64(cost.and_then(|c| c.get("cache_write"))),
        currency: None,
    })
}

fn merge_entry_with_offline(
    base: Option<&RegistryEntry>,
    incoming: &RegistryEntry,
    is_domestic: bool,
) -> RegistryEntry {
    let Some(base) = base else {
        return if is_domestic {
            incoming.without_pricing()
        } else {
            incoming.clone()
        };
    };
    if is_domestic {
        let mut next = base.clone();
        if (next.label.is_empty() || next.label == next.id)
            && !incoming.label.is_empty()
            && incoming.label != incoming.id
        {
            next.label = incoming.label.clone();
        }
        if next.supports_vision.is_none() {
            next.supports_vision = incoming.supports_vision;
        }
        if next.supports_reasoning.is_none() {
            next.supports_reasoning = incoming.supports_reasoning;
        }
        if next.context_window.is_none() {
            next.context_window = incoming.context_window;
        }
        if next.max_output_tokens.is_none() {
            next.max_output_tokens = incoming.max_output_tokens;
        }
        if next.reasoning_effort_values.is_none() {
            next.reasoning_effort_values = incoming.reasoning_effort_values.clone();
        }
        return next;
    }
    let use_incoming_pricing = incoming.has_any_pricing();
    RegistryEntry {
        id: if incoming.id.is_empty() {
            base.id.clone()
        } else {
            incoming.id.clone()
        },
        label: if !incoming.label.is_empty()
            && (incoming.label != incoming.id || base.label.is_empty())
        {
            incoming.label.clone()
        } else {
            base.label.clone()
        },
        context_window: incoming.context_window.or(base.context_window),
        max_output_tokens: incoming.max_output_tokens.or(base.max_output_tokens),
        supports_vision: incoming.supports_vision.or(base.supports_vision),
        supports_reasoning: incoming.supports_reasoning.or(base.supports_reasoning),
        reasoning_effort_values: incoming
            .reasoning_effort_values
            .clone()
            .or_else(|| base.reasoning_effort_values.clone()),
        input_price: if use_incoming_pricing {
            incoming.input_price
        } else {
            base.input_price
        },
        output_price: if use_incoming_pricing {
            incoming.output_price
        } else {
            base.output_price
        },
        cache_read_price: if use_incoming_pricing {
            incoming.cache_read_price
        } else {
            base.cache_read_price
        },
        cache_write_price: if use_incoming_pricing {
            incoming.cache_write_price
        } else {
            base.cache_write_price
        },
        currency: if use_incoming_pricing {
            incoming.currency.clone()
        } else {
            base.currency.clone()
        },
    }
}

fn set_merged_key(
    merged: &mut HashMap<String, RegistryEntry>,
    claimed_online: &mut HashSet<String>,
    key: &str,
    incoming: &RegistryEntry,
    is_domestic: bool,
    allow_overwrite_base: bool,
) {
    let exact = key.trim();
    if !exact.is_empty() && !claimed_online.contains(exact) {
        let existing = merged.get(exact).cloned();
        if existing.is_none() || allow_overwrite_base {
            merged.insert(
                exact.to_owned(),
                merge_entry_with_offline(existing.as_ref(), incoming, is_domestic),
            );
            claimed_online.insert(exact.to_owned());
        }
    }
    let canonical = canonicalize_model_id(key);
    if !canonical.is_empty() && !claimed_online.contains(&canonical) {
        let existing = merged.get(&canonical).cloned();
        if existing.is_none() || allow_overwrite_base {
            merged.insert(
                canonical.clone(),
                merge_entry_with_offline(existing.as_ref(), incoming, is_domestic),
            );
            claimed_online.insert(canonical);
        }
    }
}

fn merge_online_data_with_offline(data: &Value) -> Arc<RegistryIndex> {
    let base = offline_registry();
    let mut merged = base.entries.clone();
    let mut claimed_online = HashSet::new();
    let Some(root) = data.as_object() else {
        return Arc::clone(base);
    };
    let mut generic = Vec::new();
    let mut other = Vec::new();
    for (raw_pid, provider) in root {
        let Some(models) = provider.get("models").and_then(Value::as_object) else {
            continue;
        };
        let pid = raw_pid.trim().to_ascii_lowercase();
        if pid.is_empty() {
            continue;
        }
        if is_generic_provider(&pid) {
            generic.push((pid, models));
        } else {
            other.push((pid, models));
        }
    }
    for (pid, models) in generic {
        for (key, raw_entry) in models {
            let Some(entry) = normalize_models_dev_entry(raw_entry) else {
                continue;
            };
            set_merged_key(
                &mut merged,
                &mut claimed_online,
                &format!("{pid}/{}", entry.id),
                &entry,
                false,
                true,
            );
            set_merged_key(
                &mut merged,
                &mut claimed_online,
                &format!("{pid}/{key}"),
                &entry,
                false,
                true,
            );
            set_merged_key(
                &mut merged,
                &mut claimed_online,
                &entry.id,
                &entry,
                false,
                true,
            );
            set_merged_key(&mut merged, &mut claimed_online, key, &entry, false, true);
        }
    }
    for (pid, models) in other {
        let is_domestic = is_domestic_provider(&pid);
        for (key, raw_entry) in models {
            let Some(entry) = normalize_models_dev_entry(raw_entry) else {
                continue;
            };
            set_merged_key(
                &mut merged,
                &mut claimed_online,
                &format!("{pid}/{}", entry.id),
                &entry,
                is_domestic,
                true,
            );
            set_merged_key(
                &mut merged,
                &mut claimed_online,
                &format!("{pid}/{key}"),
                &entry,
                is_domestic,
                true,
            );
            for unprefixed in [entry.id.as_str(), key.as_str()] {
                let normalized = unprefixed.trim();
                if normalized.is_empty() || has_domestic_prefix(normalized) {
                    continue;
                }
                let has_scoped = normalized.contains('/');
                set_merged_key(
                    &mut merged,
                    &mut claimed_online,
                    normalized,
                    &entry,
                    is_domestic,
                    !is_domestic && !has_scoped,
                );
            }
        }
    }
    Arc::new(RegistryIndex {
        entries: merged,
        scoped_domestic: true,
    })
}

fn compact_models_dev_payload(raw_data: &Value) -> Option<Value> {
    let root = raw_data.as_object()?;
    let mut compacted = Map::new();
    for (pid, provider) in root {
        let Some(models_obj) = provider.get("models").and_then(Value::as_object) else {
            continue;
        };
        let mut models = Map::new();
        for (key, raw_entry) in models_obj {
            let Some(entry) = normalize_models_dev_entry(raw_entry) else {
                continue;
            };
            let mut item = Map::new();
            item.insert("id".into(), json!(entry.id));
            if !entry.label.is_empty() && entry.label != entry.id {
                item.insert("name".into(), json!(entry.label));
            }
            if let Some(arr) = raw_entry
                .get("modalities")
                .and_then(|m| m.get("input"))
                .and_then(Value::as_array)
            {
                item.insert("modalities".into(), json!({ "input": arr }));
            }
            if entry.context_window.is_some() || entry.max_output_tokens.is_some() {
                let mut lim = Map::new();
                if let Some(c) = entry.context_window {
                    lim.insert("context".into(), json!(c));
                }
                if let Some(o) = entry.max_output_tokens {
                    lim.insert("output".into(), json!(o));
                }
                item.insert("limit".into(), Value::Object(lim));
            }
            if let Some(r) = entry.supports_reasoning {
                item.insert("reasoning".into(), json!(r));
            }
            if let Some(ref eff) = entry.reasoning_effort_values {
                item.insert(
                    "reasoning_options".into(),
                    json!([{ "type": "effort", "values": eff }]),
                );
            }
            if entry.has_any_pricing() {
                let mut cost = Map::new();
                if let Some(v) = entry.input_price {
                    cost.insert("input".into(), json!(v));
                }
                if let Some(v) = entry.output_price {
                    cost.insert("output".into(), json!(v));
                }
                if let Some(v) = entry.cache_read_price {
                    cost.insert("cache_read".into(), json!(v));
                }
                if let Some(v) = entry.cache_write_price {
                    cost.insert("cache_write".into(), json!(v));
                }
                item.insert("cost".into(), Value::Object(cost));
            }
            models.insert(key.clone(), Value::Object(item));
        }
        if !models.is_empty() {
            compacted.insert(pid.clone(), json!({ "models": models }));
        }
    }
    Some(Value::Object(compacted))
}

fn cache_path_for(home: &Path) -> PathBuf {
    home.join("cache").join("models-dev-registry.json")
}

fn read_disk_cache(path: &Path) -> Option<(u64, Value)> {
    let raw = std::fs::read(path).ok()?;
    let parsed: Value = serde_json::from_slice(&raw).ok()?;
    if parsed.get("schemaVersion").and_then(Value::as_u64) != Some(DISK_CACHE_SCHEMA_VERSION) {
        return None;
    }
    let fetched_at = parsed.get("fetchedAt").and_then(Value::as_u64)?;
    let data = parsed.get("data").filter(|v| v.is_object())?.clone();
    Some((fetched_at, data))
}

fn write_disk_cache(path: &Path, fetched_at: u64, data: &Value) {
    let Some(dir) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let Ok(bytes) = serde_json::to_vec(&json!({
        "schemaVersion": DISK_CACHE_SCHEMA_VERSION,
        "fetchedAt": fetched_at,
        "data": data,
    })) else {
        return;
    };
    if let Ok(mut tmp) = tempfile::NamedTempFile::new_in(dir)
        && tmp.write_all(&bytes).is_ok()
    {
        let _ = tmp.persist(path);
    }
}

fn resolve_models_dev_url(home: &Path) -> Option<String> {
    #[cfg(any(test, feature = "test-fixtures"))]
    {
        let fixture = home.join(".native-models-dev-fixture.json");
        if fixture.is_file() && home.join(".native-cli-fixture").is_file() {
            if let Ok(doc) = super::read(&fixture)
                && let Some(u) = doc
                    .get("url")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            {
                return Some(u.to_owned());
            }
            return None;
        }
        // Isolated test homes should never hit the live public internet for models.dev.
        if home.join(".native-cli-fixture").is_file() {
            return None;
        }
    }
    let _ = home;
    Some(MODELS_DEV_URL.to_owned())
}

async fn fetch_models_dev_registry(
    home: &Path,
    force_refresh: bool,
    cancel: &CancellationToken,
) -> Arc<RegistryIndex> {
    let cache_path = cache_path_for(home);
    let url_opt = resolve_models_dev_url(home);
    let url = url_opt.as_deref().unwrap_or(MODELS_DEV_URL);
    let cache_key = format!("{}\0{url}", cache_path.display());
    let now = now_ms();

    if !force_refresh
        && let Ok(guard) = REGISTRY_CACHE.lock()
        && let Some(cached) = guard.get(&cache_key)
        && now.saturating_sub(cached.fetched_at) < DEFAULT_CACHE_TTL_MS
    {
        return Arc::clone(&cached.index);
    }

    let _flight = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Arc::clone(offline_registry()),
        lock = REGISTRY_INFLIGHT.lock() => lock,
    };

    let now = now_ms();
    if !force_refresh
        && let Ok(guard) = REGISTRY_CACHE.lock()
        && let Some(cached) = guard.get(&cache_key)
        && now.saturating_sub(cached.fetched_at) < DEFAULT_CACHE_TTL_MS
    {
        return Arc::clone(&cached.index);
    }
    if force_refresh
        && let Ok(guard) = LAST_REMOTE_FETCH.lock()
        && let Some(&last) = guard.get(&cache_key)
        && now.saturating_sub(last) < DEFAULT_MISS_REFRESH_COOLDOWN_MS
    {
        if let Ok(c) = REGISTRY_CACHE.lock()
            && let Some(cached) = c.get(&cache_key)
        {
            return Arc::clone(&cached.index);
        }
        if let Some((_, data)) = read_disk_cache(&cache_path) {
            return merge_online_data_with_offline(&data);
        }
        return Arc::clone(offline_registry());
    }

    let disk = read_disk_cache(&cache_path);
    if !force_refresh
        && let Some((fetched_at, ref data)) = disk
        && now.saturating_sub(fetched_at) < DEFAULT_CACHE_TTL_MS
    {
        let merged = merge_online_data_with_offline(data);
        if let Ok(mut guard) = REGISTRY_CACHE.lock() {
            guard.insert(
                cache_key,
                CachedRegistry {
                    index: Arc::clone(&merged),
                    fetched_at,
                },
            );
        }
        return merged;
    }

    let Some(remote_url) = url_opt else {
        return disk
            .map(|(_, data)| merge_online_data_with_offline(&data))
            .unwrap_or_else(|| Arc::clone(offline_registry()));
    };

    if let Ok(mut guard) = LAST_REMOTE_FETCH.lock() {
        guard.insert(cache_key.clone(), now);
    }

    if let Ok(parsed_url) = Url::parse(&remote_url)
        && let Ok(network) = Network::new()
        && let Ok(prepared) = network.prepare(&parsed_url, cancel).await
        && let Ok(client) = prepared.builder.timeout(MODELS_DEV_TIMEOUT).build()
        && let Ok(Ok(mut resp)) = tokio::time::timeout(
            MODELS_DEV_TIMEOUT,
            client
                .get(parsed_url)
                .header("accept", "application/json")
                .send(),
        )
        .await
        && resp.status().is_success()
    {
        let mut bytes = Vec::new();
        let mut ok = true;
        while let Ok(Some(chunk)) = resp.chunk().await {
            if bytes.len() + chunk.len() > MAX_MODELS_DEV_BODY_BYTES {
                ok = false;
                break;
            }
            bytes.extend_from_slice(&chunk);
        }
        if ok
            && let Ok(raw) = serde_json::from_slice::<Value>(&bytes)
            && let Some(compacted) = compact_models_dev_payload(&raw)
        {
            let fetched_at = now_ms();
            let merged = merge_online_data_with_offline(&compacted);
            write_disk_cache(&cache_path, fetched_at, &compacted);
            if let Ok(mut guard) = REGISTRY_CACHE.lock() {
                guard.insert(
                    cache_key.clone(),
                    CachedRegistry {
                        index: Arc::clone(&merged),
                        fetched_at,
                    },
                );
            }
            if let Ok(mut guard) = LAST_REMOTE_FETCH.lock() {
                guard.insert(cache_key, fetched_at);
            }
            return merged;
        }
    }

    if let Ok(guard) = REGISTRY_CACHE.lock()
        && let Some(cached) = guard.get(&cache_key)
    {
        return Arc::clone(&cached.index);
    }
    if let Some((_, data)) = disk {
        return merge_online_data_with_offline(&data);
    }
    Arc::clone(offline_registry())
}

pub(crate) fn lookup_models_dev_metadata<'a>(
    registry: &'a RegistryIndex,
    model_id: &str,
    base_url: Option<&str>,
) -> Option<&'a RegistryEntry> {
    let exact = model_id.trim();
    if exact.is_empty() {
        return None;
    }
    if let Some(provider) = catalog_provider(base_url) {
        let key = format!("{provider}/{exact}");
        let scoped = registry
            .entries
            .get(&key)
            .or_else(|| registry.entries.get(&canonicalize_model_id(&key)));
        if scoped.is_some() || (is_domestic_provider(provider) && registry.scoped_domestic) {
            return scoped;
        }
    }
    if let Some(hit) = registry.entries.get(exact) {
        return Some(hit);
    }
    let canonical = canonicalize_model_id(exact);
    if !canonical.is_empty() {
        return registry.entries.get(&canonical);
    }
    None
}

fn gemini_pricing_table() -> &'static Value {
    static TABLE: OnceLock<Value> = OnceLock::new();
    TABLE.get_or_init(|| {
        serde_json::from_str(include_str!(
            "../../../../packages/protocol/src/gemini-standard-pricing.json"
        ))
        .expect("bundled gemini standard pricing")
    })
}

fn gemini_reference_price(model_id: &str) -> Map<String, Value> {
    let mut id = model_id.trim().trim_start_matches("models/").to_owned();
    let now_s = time::OffsetDateTime::now_utc().unix_timestamp();
    // 2026-12-01T08:00:00Z = 1796112000; 2027-01-01T08:00:00Z = 1798790400
    if now_s >= 1_796_112_000 {
        id = match id.as_str() {
            "gemini-2.5-pro" => "gemini-3.8-flash".to_owned(),
            "gemini-2.5-flash" => "gemini-3.5-flash-lite".to_owned(),
            _ => id,
        };
    }
    let Some(row) = gemini_pricing_table().get(&id) else {
        return Map::new();
    };
    let rate = if now_s >= 1_798_790_400 {
        row.get("afterNewYear").unwrap_or(&row["standard"])
    } else {
        &row["standard"]
    };
    let mut out = Map::new();
    if let Some(v) = finite_nonneg_f64(rate.get("inputPrice")) {
        out.insert("inputPrice".into(), json!(v));
    }
    if let Some(v) = finite_nonneg_f64(rate.get("outputPrice")) {
        out.insert("outputPrice".into(), json!(v));
    }
    if let Some(v) = finite_nonneg_f64(rate.get("cacheReadPrice")) {
        out.insert("cacheReadPrice".into(), json!(v));
    }
    out.insert("pricingSource".into(), json!("gemini-official-reference"));
    if let Some(long) = row.get("longContext").filter(|v| v.is_object()) {
        out.insert("longContextInputThreshold".into(), json!(200_000));
        if let Some(v) = finite_nonneg_f64(long.get("inputPrice")) {
            out.insert("longContextInputPrice".into(), json!(v));
        }
        if let Some(v) = finite_nonneg_f64(long.get("outputPrice")) {
            out.insert("longContextOutputPrice".into(), json!(v));
        }
        if let Some(v) = finite_nonneg_f64(long.get("cacheReadPrice")) {
            out.insert("longContextCacheReadPrice".into(), json!(v));
        }
    }
    out
}

fn object_has_any_pricing(obj: &Map<String, Value>) -> bool {
    PRICING_FIELDS
        .iter()
        .any(|f| obj.get(*f).is_some_and(|v| !v.is_null()))
}

fn enrich_models_with_registry(
    models: Vec<Value>,
    registry: &RegistryIndex,
    base_url: Option<&str>,
) -> Vec<Value> {
    models
        .into_iter()
        .map(|model| {
            let Some(mut obj) = model.as_object().cloned() else {
                return model;
            };
            let model_id = obj
                .get("id")
                .or_else(|| obj.get("model"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let Some(meta) = lookup_models_dev_metadata(registry, model_id, base_url) else {
                return Value::Object(obj);
            };
            let provider_has_metadata =
                obj.get("metadataSource").and_then(Value::as_str) == Some("provider");
            let current_currency = obj.get("currency").and_then(Value::as_str).unwrap_or("USD");
            let sources_differ = meta
                .currency
                .as_deref()
                .is_some_and(|c| c != current_currency)
                && object_has_any_pricing(&obj);
            let pricing_source = obj.get("pricingSource").and_then(Value::as_str);
            let preserve_pricing_gaps = sources_differ
                || matches!(pricing_source, Some("manual" | "gemini-official-reference"));
            let provider_has_pricing = preserve_pricing_gaps || pricing_source == Some("provider");

            if obj
                .get("label")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
            {
                obj.insert("label".into(), json!(meta.label));
            }
            if obj.get("contextWindow").is_none_or(Value::is_null)
                && let Some(v) = meta.context_window
            {
                obj.insert("contextWindow".into(), json!(v));
            }
            if obj.get("maxOutputTokens").is_none_or(Value::is_null)
                && let Some(v) = meta.max_output_tokens
            {
                obj.insert("maxOutputTokens".into(), json!(v));
            }
            if obj.get("supportsVision").is_none_or(Value::is_null)
                && let Some(v) = meta.supports_vision
            {
                obj.insert("supportsVision".into(), json!(v));
            }
            if obj.get("supportsReasoning").is_none_or(Value::is_null)
                && let Some(v) = meta.supports_reasoning
            {
                obj.insert("supportsReasoning".into(), json!(v));
            }
            if !preserve_pricing_gaps {
                if obj.get("inputPrice").is_none_or(Value::is_null)
                    && let Some(v) = meta.input_price
                {
                    obj.insert("inputPrice".into(), json!(v));
                }
                if obj.get("outputPrice").is_none_or(Value::is_null)
                    && let Some(v) = meta.output_price
                {
                    obj.insert("outputPrice".into(), json!(v));
                }
                if obj.get("cacheReadPrice").is_none_or(Value::is_null)
                    && let Some(v) = meta.cache_read_price
                {
                    obj.insert("cacheReadPrice".into(), json!(v));
                }
                if obj.get("cacheWritePrice").is_none_or(Value::is_null)
                    && let Some(v) = meta.cache_write_price
                {
                    obj.insert("cacheWritePrice".into(), json!(v));
                }
                if obj.get("currency").is_none_or(Value::is_null)
                    && let Some(ref c) = meta.currency
                {
                    obj.insert("currency".into(), json!(c));
                }
            }
            if !provider_has_metadata {
                if let Some(ref eff) = meta.reasoning_effort_values {
                    obj.insert("reasoningEffortValues".into(), json!(eff));
                } else {
                    obj.remove("reasoningEffortValues");
                }
            }
            obj.insert(
                "metadataSource".into(),
                json!(if provider_has_metadata {
                    "provider"
                } else {
                    "models.dev"
                }),
            );
            if !provider_has_pricing && (object_has_any_pricing(&obj) || meta.has_any_pricing()) {
                obj.insert("pricingSource".into(), json!("models.dev-reference"));
            }
            Value::Object(obj)
        })
        .collect()
}

fn backfill_policy(item: &Value) -> (bool, bool, bool) {
    let pricing_src = item.get("pricingSource").and_then(Value::as_str);
    let meta_src = item.get("metadataSource").and_then(Value::as_str);
    let auth = item.get("authMethod").and_then(Value::as_str);
    let skip_pricing = matches!(
        pricing_src,
        Some("manual" | "provider" | "gemini-official-reference")
    );
    let skip_capabilities = auth == Some("oauth_chatgpt")
        || matches!(meta_src, Some("manual" | "provider"))
        || pricing_src == Some("provider");
    let skip_cache_write = auth == Some("oauth_chatgpt");
    (skip_pricing, skip_capabilities, skip_cache_write)
}

pub fn can_backfill_from_registry(item: &Value) -> bool {
    let Some(obj) = item.as_object() else {
        return false;
    };
    let model_id = obj
        .get("model")
        .or_else(|| obj.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if model_id.is_empty() {
        return false;
    }
    let (skip_pricing, skip_capabilities, skip_cache_write) = backfill_policy(item);
    if skip_pricing && skip_capabilities {
        return false;
    }
    if !skip_pricing {
        let missing_price = PRICING_FIELDS.iter().any(|field| {
            !(skip_cache_write && *field == "cacheWritePrice")
                && obj.get(*field).is_none_or(Value::is_null)
        });
        if missing_price {
            return true;
        }
    }
    if !skip_capabilities {
        let missing_cap = CAPABILITY_FIELDS
            .iter()
            .any(|field| obj.get(*field).is_none_or(Value::is_null))
            || obj.get("reasoningEffortValues").is_none_or(Value::is_null);
        if missing_cap {
            return true;
        }
    }
    false
}

pub(crate) fn fill_missing_pricing_from_registry(
    item: &Value,
    registry: &RegistryIndex,
) -> (Value, bool) {
    let Some(mut obj) = item.as_object().cloned() else {
        return (item.clone(), false);
    };
    let model_id = obj
        .get("model")
        .or_else(|| obj.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let base_url = obj.get("baseUrl").and_then(Value::as_str);
    let Some(meta) = lookup_models_dev_metadata(registry, model_id, base_url) else {
        return (item.clone(), false);
    };
    let (skip_pricing, skip_capabilities, skip_cache_write) = backfill_policy(item);
    let mut pricing_changed = false;
    let mut cap_changed = false;

    if !skip_pricing {
        let meta_curr = meta.currency.as_deref().unwrap_or("USD");
        let item_curr = obj.get("currency").and_then(Value::as_str).unwrap_or("USD");
        let mut skip_for_currency = false;
        if meta_curr != item_curr && meta.has_any_pricing() {
            if obj.get("currency").is_some_and(|v| !v.is_null())
                && obj.get("pricingSource").is_none_or(Value::is_null)
            {
                skip_for_currency = true;
            } else {
                for field in PRICING_FIELDS {
                    obj.remove(*field);
                }
                if let Some(ref c) = meta.currency {
                    obj.insert("currency".into(), json!(c));
                } else {
                    obj.remove("currency");
                }
                pricing_changed = true;
            }
        }
        if !skip_for_currency {
            let pairs = [
                ("inputPrice", meta.input_price),
                ("outputPrice", meta.output_price),
                ("cacheReadPrice", meta.cache_read_price),
                ("cacheWritePrice", meta.cache_write_price),
            ];
            for (field, val) in pairs {
                if skip_cache_write && field == "cacheWritePrice" {
                    continue;
                }
                if obj.get(field).is_none_or(Value::is_null)
                    && let Some(v) = val
                {
                    obj.insert(field.into(), json!(v));
                    pricing_changed = true;
                }
            }
        }
    }

    if !skip_capabilities {
        if obj.get("supportsVision").is_none_or(Value::is_null)
            && let Some(v) = meta.supports_vision
        {
            obj.insert("supportsVision".into(), json!(v));
            cap_changed = true;
        }
        if obj.get("supportsReasoning").is_none_or(Value::is_null)
            && let Some(v) = meta.supports_reasoning
        {
            obj.insert("supportsReasoning".into(), json!(v));
            cap_changed = true;
        }
        if obj.get("contextWindow").is_none_or(Value::is_null)
            && let Some(v) = meta.context_window
        {
            obj.insert("contextWindow".into(), json!(v));
            cap_changed = true;
        }
        if obj.get("maxOutputTokens").is_none_or(Value::is_null)
            && let Some(v) = meta.max_output_tokens
        {
            obj.insert("maxOutputTokens".into(), json!(v));
            cap_changed = true;
        }
        if obj.get("reasoningEffortValues").is_none_or(Value::is_null)
            && let Some(ref eff) = meta.reasoning_effort_values
        {
            obj.insert("reasoningEffortValues".into(), json!(eff));
            cap_changed = true;
        }
    }

    if !pricing_changed && !cap_changed {
        return (item.clone(), false);
    }
    if pricing_changed && obj.get("pricingSource").is_none_or(Value::is_null) {
        obj.insert("pricingSource".into(), json!("models.dev-reference"));
    }
    if obj.get("metadataSource").is_none_or(Value::is_null) {
        obj.insert("metadataSource".into(), json!("models.dev"));
    }
    obj.insert("metadataSyncedAt".into(), json!(now_iso()));
    (Value::Object(obj), true)
}

/// A direct caller cannot establish either ownership or an operation scope.
pub async fn backfill_missing_pricing(
    _home: &Path,
    _cancel: &CancellationToken,
) -> Result<Value, String> {
    Err("DIRECTORY_ISOLATION_REQUIRED".into())
}

/// Explicit maintenance is evaluated against the admitted snapshot using
/// only the bundled reference. No catalog refresh or network under the lock.
pub fn plan_offline_backfill(doc: &Value) -> Result<(Value, usize), String> {
    let mut next = doc.clone();
    let channels: std::collections::HashMap<_, _> = doc["channels"]
        .as_array()
        .ok_or("INVALID_DIRECTORY")?
        .iter()
        .filter_map(|ch| Some((ch["id"].as_str()?, ch)))
        .collect();
    let mut updated = 0;
    for row in next["models"].as_array_mut().ok_or("INVALID_DIRECTORY")? {
        let group = row["groupId"].as_str().ok_or("INVALID_DIRECTORY")?;
        let channel = channels.get(group).ok_or("INVALID_DIRECTORY")?;
        let mut merged = channel.as_object().cloned().ok_or("INVALID_DIRECTORY")?;
        let row = row.as_object_mut().ok_or("INVALID_DIRECTORY")?;
        merged.extend(row.clone());
        let item = Value::Object(merged);
        if !can_backfill_from_registry(&item) {
            continue;
        }
        let (filled, changed) = fill_missing_pricing_from_registry(&item, offline_registry());
        if !changed {
            continue;
        }
        for field in [
            "inputPrice",
            "outputPrice",
            "cacheReadPrice",
            "cacheWritePrice",
            "currency",
            "pricingSource",
            "metadataSource",
            "metadataSyncedAt",
            "supportsVision",
            "supportsReasoning",
            "contextWindow",
            "maxOutputTokens",
            "reasoningEffortValues",
        ] {
            if item.get(field) == filled.get(field) {
                continue;
            }
            if channel.get(field).is_some() {
                return Err("AMBIGUOUS_CHANNEL_METADATA".into());
            }
            if let Some(v) = filled.get(field) {
                row.insert(field.into(), v.clone());
            } else {
                row.remove(field);
            }
        }
        updated += 1;
    }
    Ok((next, updated))
}

fn is_likely_chat_model(id: &str) -> bool {
    !id.is_empty() && !NON_CHAT_MODEL_RE.is_match(id)
}

fn rewrite_deepseek_catalog_request(
    base_url: &str,
    wire: &str,
    headers: &Map<String, Value>,
    api_key: Option<&str>,
) -> (String, String, Map<String, Value>) {
    let root = base_url.trim().trim_end_matches('/').to_owned();
    if root.is_empty() {
        return (root, wire.to_owned(), headers.clone());
    }
    let anthropic_root = DEEPSEEK_ANTHROPIC_BASE_URL.trim_end_matches('/');
    let openai_root = DEEPSEEK_OPENAI_BASE_URL.trim_end_matches('/');
    let lower_root = root.to_ascii_lowercase();
    let is_deepseek_anthropic = root == anthropic_root
        || root.starts_with(&format!("{anthropic_root}/"))
        || ((lower_root.starts_with("https://api.deepseek.com")
            || lower_root.starts_with("http://api.deepseek.com"))
            && (lower_root.ends_with("/anthropic") || lower_root.contains("/anthropic/")));
    if !is_deepseek_anthropic {
        return (root, wire.to_owned(), headers.clone());
    }
    let mut next_headers = Map::new();
    let mut existing_auth: Option<String> = None;
    let mut existing_x_key: Option<String> = None;
    for (k, v) in headers {
        let lower = k.to_ascii_lowercase();
        if lower == "authorization" {
            existing_auth = v.as_str().map(str::to_owned);
        }
        if lower == "x-api-key" {
            existing_x_key = v.as_str().map(str::to_owned);
            continue;
        }
        if lower == "anthropic-version" || lower == "content-type" {
            continue;
        }
        next_headers.insert(k.clone(), v.clone());
    }
    let bearer = api_key
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            existing_auth.and_then(|a| {
                let trimmed = a
                    .strip_prefix("Bearer ")
                    .or_else(|| a.strip_prefix("bearer "))
                    .unwrap_or(&a)
                    .trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            })
        })
        .or_else(|| {
            existing_x_key
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        });
    if let Some(token) = bearer {
        next_headers.insert("Authorization".into(), json!(format!("Bearer {token}")));
    }
    (
        openai_root.to_owned(),
        "openai-chat".to_owned(),
        next_headers,
    )
}

fn normalize_api_model_list(data: &Value, wire: &str) -> Vec<Value> {
    if wire == "gemini" {
        let arr = data
            .get("models")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        return arr
            .iter()
            .filter_map(|m| {
                let name = m.get("name").and_then(Value::as_str)?;
                if let Some(methods) = m
                    .get("supportedGenerationMethods")
                    .and_then(Value::as_array)
                    && !methods
                        .iter()
                        .any(|v| v.as_str() == Some("generateContent"))
                {
                    return None;
                }
                let id = name.trim_start_matches("models/");
                if id.is_empty() {
                    return None;
                }
                let mut obj = Map::new();
                obj.insert("id".into(), json!(id));
                obj.insert(
                    "label".into(),
                    json!(
                        m.get("displayName")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(id)
                    ),
                );
                if let Some(v) = finite_nonneg_u64(m.get("inputTokenLimit")) {
                    obj.insert("contextWindow".into(), json!(v));
                }
                if let Some(v) = finite_nonneg_u64(m.get("outputTokenLimit")) {
                    obj.insert("maxOutputTokens".into(), json!(v));
                }
                Some(Value::Object(obj))
            })
            .collect();
    }

    let arr = data
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| data.get("models").and_then(Value::as_array))
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    arr.iter()
        .filter_map(|m| {
            let id = m
                .get("id")
                .or_else(|| m.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?;
            let label = m
                .get("display_name")
                .or_else(|| m.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(id);

            let created = m.get("created").and_then(Value::as_f64).or_else(|| {
                m.get("created_at")
                    .and_then(Value::as_str)
                    .and_then(|s| {
                        time::OffsetDateTime::parse(
                            s,
                            &time::format_description::well_known::Rfc3339,
                        )
                        .ok()
                    })
                    .map(|dt| dt.unix_timestamp() as f64)
            });

            let input_modalities = m
                .get("architecture")
                .and_then(|a| a.get("input_modalities"))
                .or_else(|| m.get("supported_input_modalities"))
                .and_then(Value::as_array);
            let pricing = m.get("pricing");

            let context_window = finite_nonneg_u64(m.get("contextWindow"))
                .or_else(|| finite_nonneg_u64(m.get("context_window")))
                .or_else(|| finite_nonneg_u64(m.get("context_length")));
            let max_output_tokens = finite_nonneg_u64(m.get("maxOutputTokens"))
                .or_else(|| finite_nonneg_u64(m.get("max_output_tokens")))
                .or_else(|| finite_nonneg_u64(m.get("max_completion_tokens")))
                .or_else(|| {
                    finite_nonneg_u64(
                        m.get("top_provider")
                            .and_then(|tp| tp.get("max_completion_tokens")),
                    )
                });

            let input_price = finite_nonneg_f64(m.get("inputPrice"))
                .or_else(|| finite_nonneg_f64(pricing.and_then(|p| p.get("input"))))
                .or_else(|| finite_nonneg_f64(pricing.and_then(|p| p.get("prompt"))));
            let output_price = finite_nonneg_f64(m.get("outputPrice"))
                .or_else(|| finite_nonneg_f64(pricing.and_then(|p| p.get("output"))))
                .or_else(|| finite_nonneg_f64(pricing.and_then(|p| p.get("completion"))));
            let cache_read_price = finite_nonneg_f64(m.get("cacheReadPrice"))
                .or_else(|| finite_nonneg_f64(pricing.and_then(|p| p.get("cache_read"))));
            let cache_write_price = finite_nonneg_f64(m.get("cacheWritePrice"))
                .or_else(|| finite_nonneg_f64(pricing.and_then(|p| p.get("cache_write"))));

            let supports_vision = input_modalities.map(|arr| {
                arr.iter()
                    .any(|v| v.as_str().is_some_and(|s| s.eq_ignore_ascii_case("image")))
            });
            let supports_reasoning = m
                .get("supportsReasoning")
                .and_then(Value::as_bool)
                .or_else(|| m.get("reasoning").and_then(Value::as_bool));
            let effort_values = reasoning_effort_values_from_options(m.get("reasoning_options"));
            let currency = pricing
                .and_then(|p| p.get("currency"))
                .or_else(|| m.get("currency"))
                .and_then(Value::as_str)
                .filter(|c| matches!(*c, "USD" | "CNY"));

            let provider_has_price = input_price.is_some()
                || output_price.is_some()
                || cache_read_price.is_some()
                || cache_write_price.is_some();
            let provider_has_meta = provider_has_price
                || context_window.is_some()
                || max_output_tokens.is_some()
                || input_modalities.is_some()
                || supports_reasoning.is_some();

            let mut obj = Map::new();
            obj.insert("id".into(), json!(id));
            obj.insert("label".into(), json!(label));
            if let Some(c) = created.filter(|v| v.is_finite()) {
                obj.insert("created".into(), json!(c));
            }
            if let Some(v) = context_window {
                obj.insert("contextWindow".into(), json!(v));
            }
            if let Some(v) = max_output_tokens {
                obj.insert("maxOutputTokens".into(), json!(v));
            }
            if let Some(v) = supports_vision {
                obj.insert("supportsVision".into(), json!(v));
            }
            if let Some(v) = supports_reasoning {
                obj.insert("supportsReasoning".into(), json!(v));
            }
            if let Some(v) = effort_values {
                obj.insert("reasoningEffortValues".into(), json!(v));
            }
            if let Some(v) = input_price {
                obj.insert("inputPrice".into(), json!(v));
            }
            if let Some(v) = output_price {
                obj.insert("outputPrice".into(), json!(v));
            }
            if let Some(v) = cache_read_price {
                obj.insert("cacheReadPrice".into(), json!(v));
            }
            if let Some(v) = cache_write_price {
                obj.insert("cacheWritePrice".into(), json!(v));
            }
            if let Some(v) = currency {
                obj.insert("currency".into(), json!(v));
            }
            if provider_has_meta {
                obj.insert("metadataSource".into(), json!("provider"));
            }
            if provider_has_price {
                obj.insert("pricingSource".into(), json!("provider"));
            }
            Some(Value::Object(obj))
        })
        .collect()
}

fn build_header_map(headers: &Map<String, Value>) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("content-type") {
            continue;
        }
        let Some(val_str) = v.as_str() else {
            continue;
        };
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(val_str),
        ) {
            map.insert(name, val);
        }
    }
    map
}

async fn fetch_json_page(
    network: &Network,
    url: &Url,
    headers: &HeaderMap,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let prepared = network
        .prepare(url, cancel)
        .await
        .map_err(|e| format!("models list failed: {}", e.0))?;
    let client = prepared
        .builder
        .timeout(CATALOG_TIMEOUT)
        .build()
        .map_err(|_| "models list failed: client_build".to_owned())?;
    let send = client.get(url.clone()).headers(headers.clone()).send();
    let mut resp = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err("CANCELLED".to_owned()),
        r = tokio::time::timeout(CATALOG_TIMEOUT, send) => match r {
            Ok(Ok(resp)) => resp,
            Ok(Err(e)) => return Err(format!("models list failed: {e}")),
            Err(_) => return Err("models list failed: timeout".to_owned()),
        }
    };
    if !resp.status().is_success() {
        return Err(format!(
            "models list failed: HTTP {}",
            resp.status().as_u16()
        ));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("models list failed: {e}"))?
    {
        if bytes.len() + chunk.len() > MAX_CATALOG_BODY_BYTES {
            return Err("models list failed: response_too_large".to_owned());
        }
        bytes.extend_from_slice(&chunk);
    }
    decode_json_bounded(
        &bytes,
        JsonLimits {
            bytes: MAX_CATALOG_BODY_BYTES,
            nodes: 65_536,
            depth: 32,
            string_bytes: MAX_CATALOG_BODY_BYTES,
        },
    )
    .map(|v| v.value)
    .map_err(|_| "models list failed: invalid_json".to_owned())
}

async fn list_api_key_models(
    home: &Path,
    base_url: &str,
    wire: &str,
    headers: &Map<String, Value>,
    api_key: &str,
    cancel: &CancellationToken,
) -> Result<Vec<Value>, String> {
    let (root, catalog_wire, rewritten_headers) =
        rewrite_deepseek_catalog_request(base_url, wire, headers, Some(api_key));
    if root.is_empty() {
        return Err("base_url_not_configured".to_owned());
    }
    let req_headers = build_header_map(&rewritten_headers);
    let base_endpoint = if catalog_wire == "gemini" {
        let mut u =
            Url::parse(&format!("{root}/models")).map_err(|_| "base_url_invalid".to_owned())?;
        if !api_key.is_empty() {
            u.query_pairs_mut().append_pair("key", api_key);
        }
        u
    } else if catalog_wire == "anthropic-messages" {
        Url::parse(&format!("{root}/v1/models")).map_err(|_| "base_url_invalid".to_owned())?
    } else {
        Url::parse(&format!("{root}/models")).map_err(|_| "base_url_invalid".to_owned())?
    };

    let network = Network::new().map_err(|_| "network_unavailable".to_owned())?;
    let mut seen_urls = HashSet::new();
    let mut rows: Vec<(String, Value)> = Vec::new();
    let mut row_ids = HashSet::new();
    let mut next_url = Some(base_endpoint.clone());

    while let Some(current_url) = next_url.take() {
        let href = current_url.as_str().to_owned();
        if seen_urls.len() >= 64 || !seen_urls.insert(href) {
            return Err("models_pagination_invalid".to_owned());
        }
        let data = fetch_json_page(&network, &current_url, &req_headers, cancel).await?;
        for model in normalize_api_model_list(&data, &catalog_wire) {
            let id = model["id"].as_str().unwrap_or("");
            if is_likely_chat_model(id) && row_ids.insert(id.to_owned()) {
                rows.push((id.to_owned(), model));
            }
        }
        let is_gemini = catalog_wire == "gemini";
        let has_next = if is_gemini {
            data.get("nextPageToken")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty())
        } else {
            catalog_wire == "anthropic-messages"
                && data.get("has_more").and_then(Value::as_bool) == Some(true)
        };
        if has_next {
            let cursor = if is_gemini {
                data.get("nextPageToken").and_then(Value::as_str)
            } else {
                data.get("last_id").and_then(Value::as_str).or_else(|| {
                    data.get("data")
                        .and_then(Value::as_array)
                        .and_then(|arr| arr.last())
                        .and_then(|m| m.get("id"))
                        .and_then(Value::as_str)
                })
            };
            let Some(cursor) = cursor
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.len() <= 4096)
            else {
                return Err("models_cursor_invalid".to_owned());
            };
            let mut page = base_endpoint.clone();
            page.query_pairs_mut()
                .append_pair(if is_gemini { "pageToken" } else { "after_id" }, cursor);
            next_url = Some(page);
        }
    }

    let mut provider_models: Vec<Value> = rows.into_iter().map(|(_, v)| v).collect();
    // Sort newest first; entries without `created` stay after timestamped ones.
    provider_models.sort_by(|a, b| {
        let ca = a.get("created").and_then(Value::as_f64).unwrap_or(0.0);
        let cb = b.get("created").and_then(Value::as_f64).unwrap_or(0.0);
        cb.total_cmp(&ca)
    });

    let is_official_gemini = catalog_wire == "gemini"
        && Url::parse(&root).ok().is_some_and(|u| {
            u.origin().ascii_serialization() == "https://generativelanguage.googleapis.com"
        });
    if is_official_gemini {
        for model in &mut provider_models {
            let id = model["id"].as_str().unwrap_or("").to_owned();
            let refs = gemini_reference_price(&id);
            if let Some(obj) = model.as_object_mut() {
                for (k, v) in refs {
                    obj.insert(k, v);
                }
            }
        }
    }

    let mut registry = fetch_models_dev_registry(home, false, cancel).await;
    let has_unmatched = provider_models.iter().any(|m| {
        let id = m["id"].as_str().unwrap_or("");
        !id.is_empty() && lookup_models_dev_metadata(&registry, id, Some(&root)).is_none()
    });
    if has_unmatched {
        registry = fetch_models_dev_registry(home, true, cancel).await;
    }

    Ok(enrich_models_with_registry(
        provider_models,
        &registry,
        Some(&root),
    ))
}

fn normalize_grok_model(item: &Value) -> Option<Value> {
    let id = item.get("id").and_then(Value::as_str)?.trim();
    if id.is_empty() {
        return None;
    }
    let label = item
        .get("display_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(id);
    let context_window = finite_nonneg_u64(item.get("context_window"))
        .or_else(|| finite_nonneg_u64(item.get("context_length")))
        .or_else(|| finite_nonneg_u64(item.get("max_context_length")))
        .filter(|v| *v > 0);
    let reasoning_levels: Option<Vec<String>> = item
        .get("supported_reasoning_efforts")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty());

    let mut obj = Map::new();
    obj.insert("id".into(), json!(id));
    obj.insert("label".into(), json!(label));
    if let Some(cw) = context_window {
        obj.insert("contextWindow".into(), json!(cw));
    }
    obj.insert(
        "supportsTools".into(),
        json!(item.get("supports_tools").and_then(Value::as_bool) != Some(false)),
    );
    obj.insert(
        "supportsVision".into(),
        json!(item.get("supports_vision").and_then(Value::as_bool) != Some(false)),
    );
    obj.insert(
        "supportsReasoning".into(),
        json!(item.get("supports_reasoning").and_then(Value::as_bool) != Some(false)),
    );
    if let Some(levels) = reasoning_levels {
        obj.insert("reasoningEffortLevels".into(), json!(levels));
    }
    if let Some(def) = item.get("default_reasoning_effort").and_then(Value::as_str) {
        obj.insert("defaultReasoningEffort".into(), json!(def));
    }
    Some(Value::Object(obj))
}

/// Dynamically fetches Grok subscription models from `<base_url>/models` using the
/// given OAuth access token. Never returns hardcoded fallback models.
pub(crate) async fn list_grok_models_with_token(
    home: &Path,
    base_url: Option<&str>,
    access_token: &str,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let root = base_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(GROK_SUBSCRIPTION_BASE_URL)
        .trim_end_matches('/');
    let url =
        Url::parse(&format!("{root}/models")).map_err(|_| "grok_models_url_invalid".to_owned())?;
    let network = Network::new().map_err(|_| "network_unavailable".to_owned())?;

    let is_official_grok = url.origin().ascii_serialization() == "https://cli-chat-proxy.grok.com";
    let compat = if is_official_grok {
        Some(GrokCompatibility::new(home).map_err(|e| e.code.to_owned())?)
    } else {
        None
    };

    let build_headers = |version: Option<&str>| -> HeaderMap {
        let mut h = HeaderMap::new();
        if let Ok(v) = HeaderValue::from_str(&format!("Bearer {access_token}")) {
            h.insert("authorization", v);
        }
        h.insert("x-xai-token-auth", HeaderValue::from_static("xai-grok-cli"));
        h.insert(
            "x-grok-client-surface",
            HeaderValue::from_static("grok-build"),
        );
        h.insert("accept", HeaderValue::from_static("application/json"));
        if let Some(ver) = version
            && let Ok(v) = HeaderValue::from_str(ver)
        {
            h.insert("x-grok-client-version", v);
        }
        h
    };

    let mut version = if let Some(ref c) = compat {
        Some(
            c.fetch_version(&network, cancel, false)
                .await
                .map_err(|e| e.code.to_owned())?,
        )
    } else {
        None
    };

    let send_once = |ver: Option<String>| {
        let network = &network;
        let url = url.clone();
        let headers = build_headers(ver.as_deref());
        async move {
            let prepared = network
                .prepare(&url, cancel)
                .await
                .map_err(|e| format!("grok_models_network:{}", e.0))?;
            let client = prepared
                .builder
                .timeout(CATALOG_TIMEOUT)
                .build()
                .map_err(|_| "grok_models_client_failed".to_owned())?;
            tokio::select! {
                biased;
                _ = cancel.cancelled() => Err("CANCELLED".to_owned()),
                r = tokio::time::timeout(CATALOG_TIMEOUT, client.get(url).headers(headers).send()) => match r {
                    Ok(Ok(resp)) => Ok(resp),
                    Ok(Err(e)) => Err(format!("grok_models_failed:{e}")),
                    Err(_) => Err("grok_models_timeout".to_owned()),
                }
            }
        }
    };

    let mut resp = send_once(version.clone()).await?;
    if resp.status() == reqwest::StatusCode::UPGRADE_REQUIRED
        && let Some(ref c) = compat
        && let Ok(refreshed) = c.fetch_version(&network, cancel, true).await
        && Some(&refreshed) != version.as_ref()
    {
        version = Some(refreshed);
        resp = send_once(version).await?;
    }

    if !resp.status().is_success() {
        return Err(format!("grok_models_http_{}", resp.status().as_u16()));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("grok_models_read:{e}"))?
    {
        if bytes.len() + chunk.len() > MAX_CATALOG_BODY_BYTES {
            return Err("grok_models_too_large".to_owned());
        }
        bytes.extend_from_slice(&chunk);
    }
    let payload = decode_json_bounded(
        &bytes,
        JsonLimits {
            bytes: MAX_CATALOG_BODY_BYTES,
            nodes: 65_536,
            depth: 24,
            string_bytes: MAX_CATALOG_BODY_BYTES,
        },
    )
    .map(|v| v.value)
    .map_err(|_| "grok_models_invalid_json".to_owned())?;

    let rows = payload
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| payload.get("models").and_then(Value::as_array))
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let models: Vec<Value> = rows.iter().filter_map(normalize_grok_model).collect();
    if models.is_empty() {
        return Err("grok_models_empty".to_owned());
    }
    Ok(json!({
        "success": true,
        "models": models,
        "source": "remote",
    }))
}

/// Lists models for a saved provider (`llm:models:list`).
pub async fn list_models(home: &Path, id: &str, force: bool, cancel: &CancellationToken) -> Value {
    if id.trim().is_empty() {
        return json!({ "success": false, "models": [], "error": "provider_id_required" });
    }
    let normalized = match read_normalized_items(home) {
        Ok(n) => n,
        Err(err) => return json!({ "success": false, "models": [], "error": err }),
    };
    let Some(item) = normalized
        .items
        .iter()
        .find(|i| i["id"].as_str() == Some(id))
    else {
        return json!({ "success": false, "models": [], "error": "provider_not_found" });
    };
    let gid = group_key(item);
    let auth_method = item
        .get("authMethod")
        .and_then(Value::as_str)
        .unwrap_or("api_key");

    if auth_method == "oauth_chatgpt" {
        return match crate::subscription_catalog::list(home, &gid, force, cancel).await {
            Ok(resp) => serde_json::to_value(resp).unwrap_or_else(|_| {
                json!({ "success": false, "models": [], "error": "subscription_catalog_unavailable" })
            }),
            Err(err) => json!({
                "success": false,
                "models": [],
                "error": err.code,
            }),
        };
    }

    if auth_method == "oauth_grok" {
        if item["oauthConfigured"].as_bool() != Some(true) {
            return json!({ "success": false, "models": [], "error": "oauth_not_logged_in" });
        }
        let doc = match super::read_binding(&home.join("llm-providers.json")) {
            Ok(doc) => doc,
            Err(err) => return json!({ "success": false, "models": [], "error": err.code }),
        };
        let binding = match ModelBinding::new(home, &doc, &json!({ "modelProviderId": id })) {
            Ok(b) => b,
            Err(err) => return json!({ "success": false, "models": [], "error": err.code }),
        };
        let cred_key = format!("model/{gid}/oauth-tokens");
        let oauth = match ModelOAuth::load(home, &cred_key, "oauth_grok", binding, cancel).await {
            Ok(o) => o,
            Err(err) => return json!({ "success": false, "models": [], "error": err.code }),
        };
        let access = match oauth.access(cancel).await {
            Ok(a) => a,
            Err(err) => return json!({ "success": false, "models": [], "error": err.code }),
        };
        return match list_grok_models_with_token(
            home,
            item.get("baseUrl").and_then(Value::as_str),
            access.secret.expose(),
            cancel,
        )
        .await
        {
            Ok(val) => val,
            Err(err) => json!({ "success": false, "models": [], "error": err }),
        };
    }

    if auth_method != "api_key" {
        return json!({ "success": false, "models": [], "error": "subscription_catalog_unavailable" });
    }

    let api_key = match read_group_api_key(home, &gid, cancel).await {
        Ok(Some(secret)) => secret,
        Ok(None) => {
            return json!({ "success": false, "models": [], "error": "api_key_not_configured" });
        }
        Err(err) => return json!({ "success": false, "models": [], "error": err }),
    };

    let resolved = match resolve_channel_view(item, api_key.expose()) {
        Ok(r) => r,
        Err(err) => return json!({ "success": false, "models": [], "error": err }),
    };
    let catalog_cfg = resolve_model_catalog_request_config(item, api_key.expose());
    let (wire, base_url, headers) = if let Ok(cfg) = catalog_cfg
        && cfg.model_catalog_override
    {
        (cfg.wire, cfg.base_url, cfg.headers)
    } else {
        (resolved.wire, resolved.base_url, resolved.headers)
    };

    match list_api_key_models(home, &base_url, &wire, &headers, api_key.expose(), cancel).await {
        Ok(models) => json!({ "success": true, "models": models, "source": "remote" }),
        Err(err) => json!({ "success": false, "models": [], "error": err }),
    }
}

/// Fetches models dynamically from an unsaved draft config (`llm:models:fetch`).
pub async fn fetch_models(home: &Path, config: &Value, cancel: &CancellationToken) -> Value {
    if !config.is_object() {
        return json!({ "success": false, "models": [], "error": "config_required" });
    }
    if let Some(retired) = retired_model_config_code(config) {
        return json!({ "success": false, "models": [], "error": retired });
    }
    let api_key = config.get("apiKey").and_then(Value::as_str).unwrap_or("");
    let mut cfg_obj = config.as_object().cloned().unwrap_or_default();
    cfg_obj.insert("authMethod".into(), json!("api_key"));
    let cfg_val = Value::Object(cfg_obj);

    let resolved = match resolve_channel_view(&cfg_val, api_key) {
        Ok(r) => r,
        Err(err) => return json!({ "success": false, "models": [], "error": err }),
    };
    let catalog_cfg = resolve_model_catalog_request_config(&cfg_val, api_key);
    let (wire, base_url, headers) = if let Ok(cfg) = catalog_cfg
        && cfg.model_catalog_override
    {
        (cfg.wire, cfg.base_url, cfg.headers)
    } else {
        (resolved.wire, resolved.base_url, resolved.headers)
    };

    match list_api_key_models(home, &base_url, &wire, &headers, api_key, cancel).await {
        Ok(models) => json!({ "success": true, "models": models, "source": "remote" }),
        Err(err) => json!({ "success": false, "models": [], "error": err }),
    }
}

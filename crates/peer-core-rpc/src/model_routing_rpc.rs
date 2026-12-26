//! Domain 3 RPC handlers: Model Routing (`model_routing.get`, `model_routing.update`,
//! `model_routing.preview`) and Rust-side `RoutingProbeCache` (ADR 165 Wave 2A).

use crate::{
    protocol::RpcError,
    server::ServerContext,
    settings_rpc::{broadcast_settings_changed, read_settings},
};
use chrono::{DateTime, Local, TimeZone, Utc};
use peer_protocol::{
    model_routing::{PEER_ROUTING_RUNTIME, sort_reasoning_efforts},
    runtime_manifest::RuntimeTransport,
};
use peer_runtime::{
    harness::discovered_instances,
    manifest::{ManifestCatalog, RuntimeInstanceStore},
};
use serde_json::{Map, Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{BufRead, BufReader},
    path::Path,
    sync::Mutex,
};

const TIERS: &[&str] = &["strong", "fast", "economy", "vision"];
const MODEL_ROLES: &[&str] = &[
    "project_agent",
    "session_worker",
    "explorer",
    "verifier",
    "visual_verifier",
    "memory_curator",
    "objective_probe",
    "compactor",
    "input_predictor",
];
const UNKNOWN_CONTEXT_TOKENS: u64 = 128_000;
const EXPLORER_MIN_CONTEXT: u64 = 8_000;

/// In-memory cache of the most recent external-runtime probe observations per revision.
/// Replaces the Electron-side `routing-runtime-directory.mjs` WeakMap cache.
#[derive(Default)]
pub struct RoutingProbeCache {
    inner: Mutex<Option<ProbeRevision>>,
}

struct ProbeRevision {
    revision: u64,
    probes: HashMap<String, Value>,
}

impl RoutingProbeCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&self, revision: u64, probes: &[Value]) {
        let Ok(mut guard) = self.inner.lock() else {
            return;
        };
        if let Some(existing) = guard.as_ref()
            && revision < existing.revision
        {
            return;
        }
        let mut map = match guard.as_ref() {
            Some(existing) if existing.revision == revision => existing.probes.clone(),
            _ => HashMap::new(),
        };
        for probe in probes {
            let Some(id) = probe.get("instanceId").and_then(Value::as_str) else {
                continue;
            };
            if probe["state"]
                .as_str()
                .is_some_and(|state| state != "ready")
            {
                map.remove(id);
                continue;
            }
            let merged = if probe.get("admitted") != Some(&Value::Bool(true))
                && probe
                    .get("capabilities")
                    .and_then(|c| c.get("models"))
                    .and_then(Value::as_array)
                    .is_none_or(Vec::is_empty)
                && let Some(prior) = map.get(id)
                && prior.get("capabilities").is_some()
            {
                let mut next = probe.clone();
                if let Some(obj) = next.as_object_mut() {
                    obj.insert("capabilities".into(), prior["capabilities"].clone());
                    if let Some(rm) = prior.get("routingModels") {
                        obj.insert("routingModels".into(), rm.clone());
                    }
                }
                next
            } else {
                probe.clone()
            };
            map.insert(id.to_owned(), merged);
        }
        *guard = Some(ProbeRevision {
            revision,
            probes: map,
        });
    }

    pub fn mark_failure(&self, instance_id: Option<&str>, all: bool) {
        let Ok(mut guard) = self.inner.lock() else {
            return;
        };
        let Some(cached) = guard.as_mut() else {
            return;
        };
        for (id, row) in cached.probes.iter_mut() {
            if (all || instance_id == Some(id.as_str()))
                && let Some(obj) = row.as_object_mut()
            {
                obj.insert("admitted".into(), json!(false));
                obj.insert("diagnostic".into(), json!("runtime_probe_unavailable"));
            }
        }
    }

    pub fn get_for_revision(&self, revision: u64) -> Option<HashMap<String, Value>> {
        let guard = self.inner.lock().ok()?;
        let cached = guard.as_ref()?;
        (cached.revision == revision).then(|| cached.probes.clone())
    }
}

// ---------------------------------------------------------------------------
// Validation & normalization helpers (matching @peer-agent/protocol)
// ---------------------------------------------------------------------------

fn text(v: Option<&Value>) -> String {
    v.and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned()
}

pub(crate) fn is_model_reasoning_effort(value: &str) -> bool {
    if value.is_empty() || value.len() > 64 || value != value.trim() {
        return false;
    }
    !value.chars().any(|c| c.is_control() || c.is_whitespace())
}

pub(crate) fn model_reasoning_levels(provider: &Value) -> Vec<String> {
    if provider.get("supportsReasoning") == Some(&Value::Bool(false)) {
        return Vec::new();
    }
    if let Some(arr) = provider
        .get("reasoningEffortLevels")
        .and_then(Value::as_array)
    {
        let valid: Vec<String> = arr
            .iter()
            .filter_map(Value::as_str)
            .filter(|s| is_model_reasoning_effort(s))
            .map(str::to_owned)
            .collect();
        return sort_reasoning_efforts(valid);
    }
    if let Some(map) = provider
        .get("reasoningEffortMap")
        .and_then(Value::as_object)
    {
        let valid: Vec<String> = map
            .keys()
            .filter(|s| is_model_reasoning_effort(s))
            .cloned()
            .collect();
        return sort_reasoning_efforts(valid);
    }
    Vec::new()
}

pub(crate) fn model_default_reasoning_effort(provider: &Value) -> Option<String> {
    let levels = model_reasoning_levels(provider);
    if levels.is_empty() {
        return None;
    }
    let candidates = [
        provider.get("reasoningEffort").and_then(Value::as_str),
        provider
            .get("reasoningDefaultEffort")
            .and_then(Value::as_str),
        provider.get("defaultEffort").and_then(Value::as_str),
        Some("default"),
        Some("medium"),
        Some("high"),
        Some("low"),
    ];
    for c in candidates.into_iter().flatten() {
        if is_model_reasoning_effort(c) && levels.iter().any(|l| l == c) {
            return Some(c.to_owned());
        }
    }
    levels.into_iter().next()
}

pub(crate) fn model_supports_fast_mode(provider: &Value) -> bool {
    peer_runtime::model_config::supports_fast_channel(provider)
}

pub(crate) fn is_routable_provider(provider: &Value) -> bool {
    provider.is_object()
        && provider.get("enabled") != Some(&Value::Bool(false))
        && provider.get("apiKeyConfigured") == Some(&Value::Bool(true))
        && !text(provider.get("id")).is_empty()
}

fn provider_family(provider: &Value) -> String {
    let pt = text(provider.get("providerType"));
    if !pt.is_empty() {
        return pt.to_ascii_lowercase();
    }
    let p = text(provider.get("provider"));
    if !p.is_empty() {
        return p.to_ascii_lowercase();
    }
    let g = text(provider.get("groupId"));
    if !g.is_empty() {
        return g;
    }
    let id = text(provider.get("id"));
    if !id.is_empty() {
        return id;
    }
    "unknown".to_owned()
}

fn is_peer_only_role(role: &str) -> bool {
    matches!(
        role,
        "memory_curator" | "compactor" | "objective_probe" | "input_predictor"
    )
}

fn is_essential_role(role: &str) -> bool {
    matches!(role, "project_agent" | "session_worker")
}

fn default_role_tier(role: &str) -> Option<&'static str> {
    match role {
        "project_agent" => Some("fast"),
        "session_worker" => Some("strong"),
        "explorer" => Some("economy"),
        "verifier" => Some("strong"),
        "visual_verifier" => Some("vision"),
        "memory_curator" => Some("economy"),
        "objective_probe" => Some("economy"),
        "compactor" => Some("economy"),
        "input_predictor" => Some("fast"),
        _ => None,
    }
}

fn routing_runtime_id(target: &Value) -> String {
    let rid = text(target.get("runtimeId"));
    if rid.is_empty() {
        PEER_ROUTING_RUNTIME.to_owned()
    } else {
        rid
    }
}

fn normalize_routing_target(value: &Value) -> Option<Value> {
    let obj = value.as_object()?;
    let runtime_id = {
        let r = text(obj.get("runtimeId"));
        if r.is_empty() {
            PEER_ROUTING_RUNTIME.to_owned()
        } else {
            r
        }
    };
    let model_id = {
        let m = text(obj.get("modelId"));
        if m.is_empty() {
            if runtime_id == PEER_ROUTING_RUNTIME {
                return None;
            }
            "default".to_owned()
        } else {
            m
        }
    };
    let mut out = Map::new();
    out.insert("runtimeId".into(), Value::String(runtime_id));
    out.insert("modelId".into(), Value::String(model_id));
    match obj.get("reasoningEffort") {
        Some(Value::Null) => {
            out.insert("reasoningEffort".into(), Value::Null);
        }
        Some(Value::String(s)) if is_model_reasoning_effort(s) => {
            out.insert("reasoningEffort".into(), Value::String(s.clone()));
        }
        _ => {}
    }
    if let Some(Value::Bool(fm)) = obj.get("fastMode") {
        out.insert("fastMode".into(), Value::Bool(*fm));
    }
    Some(Value::Object(out))
}

fn tier_routing_targets(binding: &Value) -> Vec<Value> {
    let Some(obj) = binding.as_object() else {
        return Vec::new();
    };
    let make_peer = |model_id: &str| -> Value {
        let mut t = Map::new();
        t.insert("runtimeId".into(), json!(PEER_ROUTING_RUNTIME));
        t.insert("modelId".into(), json!(model_id));
        if let Some(eff) = obj.get("reasoningEffort")
            && !eff.is_null()
        {
            t.insert("reasoningEffort".into(), eff.clone());
        }
        if let Some(fm) = obj.get("fastMode").and_then(Value::as_bool) {
            t.insert("fastMode".into(), json!(fm));
        }
        Value::Object(t)
    };
    let mut targets = Vec::new();
    if let Some(pt) = obj.get("primaryTarget").filter(|v| v.is_object()) {
        targets.push(pt.clone());
    } else {
        let primary = text(obj.get("primary"));
        if !primary.is_empty() {
            targets.push(make_peer(&primary));
        }
    }
    if let Some(fb_targets) = obj.get("fallbackTargets").and_then(Value::as_array) {
        targets.extend(fb_targets.iter().cloned());
    } else if let Some(fbs) = obj.get("fallbacks").and_then(Value::as_array) {
        for fb in fbs {
            let s = text(Some(fb));
            if !s.is_empty() {
                targets.push(make_peer(&s));
            }
        }
    }
    targets
}

fn project_routing_menu_option(provider: &Value) -> Option<Value> {
    if !is_routable_provider(provider) {
        return None;
    }
    let id = text(provider.get("id"));
    let group_id = {
        let g = text(provider.get("groupId"));
        if g.is_empty() { id.clone() } else { g }
    };
    let label = [
        text(provider.get("modelLabel")),
        text(provider.get("model")),
        text(provider.get("name")),
        id.clone(),
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .unwrap_or_else(|| id.clone());
    let context_tokens = provider
        .get("contextWindow")
        .and_then(Value::as_u64)
        .filter(|&n| n > 0)
        .unwrap_or(UNKNOWN_CONTEXT_TOKENS);
    let supports_tools = provider.get("supportsTools") != Some(&Value::Bool(false))
        && provider.get("capabilities").and_then(|c| c.get("toolUse")) != Some(&Value::Bool(false));
    let levels = model_reasoning_levels(provider);
    let default_effort = model_default_reasoning_effort(provider);
    let mut out = json!({
        "id": id,
        "label": label,
        "providerName": text(provider.get("name")),
        "groupId": group_id,
        "model": text(provider.get("model")),
        "authMethod": text(provider.get("authMethod")),
        "supportsVision": provider.get("supportsVision") == Some(&Value::Bool(true)),
        "supportsTools": supports_tools,
        "supportsStructured": provider.get("supportsStructured") != Some(&Value::Bool(false)),
        "contextTokens": context_tokens,
        "available": true,
        "reasoningEffortLevels": levels,
    });
    if let Some(def) = default_effort {
        out["defaultReasoningEffort"] = Value::String(def);
    }
    Some(out)
}

fn build_default_model_routing(providers: &[Value]) -> Value {
    let usable: Vec<&Value> = providers
        .iter()
        .filter(|p| is_routable_provider(p))
        .collect();
    let primary = usable
        .iter()
        .copied()
        .find(|p| p.get("isDefault") == Some(&Value::Bool(true)))
        .or_else(|| usable.first().copied());
    let vision = usable
        .iter()
        .copied()
        .find(|p| p.get("supportsVision") == Some(&Value::Bool(true)));
    let mut tiers = Map::new();
    if let Some(p) = primary {
        let pid = text(p.get("id"));
        if !pid.is_empty() {
            for t in ["strong", "fast", "economy"] {
                tiers.insert(t.into(), json!({ "primary": pid, "fallbacks": [] }));
            }
        }
    }
    if let Some(v) = vision {
        let vid = text(v.get("id"));
        if !vid.is_empty() {
            tiers.insert("vision".into(), json!({ "primary": vid, "fallbacks": [] }));
        }
    }
    let mut roles = Map::new();
    for &role in MODEL_ROLES {
        if role == "input_predictor" {
            continue;
        }
        if let Some(tier) = default_role_tier(role) {
            roles.insert(role.into(), json!({ "mode": "tier", "tier": tier }));
        }
    }
    json!({
        "tiers": tiers,
        "roles": roles,
        "verifierPreferDifferentFamily": true,
    })
}

fn clean_tier(value: &Value) -> Option<Value> {
    let obj = value.as_object()?;
    let primary_target = obj.get("primaryTarget").and_then(normalize_routing_target);
    let primary = text(obj.get("primary"));
    if primary_target.is_none() && primary.is_empty() {
        return None;
    }
    let fallbacks: Vec<Value> = obj
        .get("fallbacks")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|v| text(Some(v)))
                .filter(|s| !s.is_empty())
                .map(Value::String)
                .collect()
        })
        .unwrap_or_default();
    let mut out = Map::new();
    out.insert("primary".into(), Value::String(primary));
    out.insert("fallbacks".into(), Value::Array(fallbacks));
    if let Some(pt) = primary_target {
        out.insert("primaryTarget".into(), pt);
    }
    if let Some(fb_targets) = obj.get("fallbackTargets").and_then(Value::as_array) {
        let cleaned: Vec<Value> = fb_targets
            .iter()
            .filter_map(normalize_routing_target)
            .collect();
        out.insert("fallbackTargets".into(), Value::Array(cleaned));
    }
    if let Some(eff) = obj.get("reasoningEffort")
        && !eff.is_null()
    {
        out.insert("reasoningEffort".into(), eff.clone());
    }
    if let Some(Value::Bool(fm)) = obj.get("fastMode") {
        out.insert("fastMode".into(), Value::Bool(*fm));
    }
    Some(Value::Object(out))
}

fn clean_role(value: &Value) -> Option<Value> {
    let obj = value.as_object()?;
    let mode = obj.get("mode").and_then(Value::as_str)?;
    let mut out = Map::new();
    match mode {
        "tier" => {
            let tier = obj.get("tier").and_then(Value::as_str)?;
            if !TIERS.contains(&tier) {
                return None;
            }
            out.insert("mode".into(), json!("tier"));
            out.insert("tier".into(), json!(tier));
        }
        "fixed" => {
            let target = obj.get("target").and_then(normalize_routing_target);
            let mp = text(obj.get("modelProviderId"));
            if target.is_none() && mp.is_empty() {
                return None;
            }
            out.insert("mode".into(), json!("fixed"));
            out.insert("modelProviderId".into(), Value::String(mp));
            if let Some(t) = target {
                out.insert("target".into(), t);
            }
        }
        "auto" => {
            let pool = obj.get("pool").and_then(Value::as_array)?;
            let cleaned: Vec<Value> = pool
                .iter()
                .map(|v| text(Some(v)))
                .filter(|s| !s.is_empty())
                .map(Value::String)
                .collect();
            out.insert("mode".into(), json!("auto"));
            out.insert("pool".into(), Value::Array(cleaned));
        }
        _ => return None,
    }
    match obj.get("reasoningEffort") {
        Some(Value::Null) => {
            out.insert("reasoningEffort".into(), Value::Null);
        }
        Some(Value::String(s)) if is_model_reasoning_effort(s) => {
            out.insert("reasoningEffort".into(), Value::String(s.clone()));
        }
        _ => {}
    }
    if let Some(Value::Bool(fm)) = obj.get("fastMode") {
        out.insert("fastMode".into(), Value::Bool(*fm));
    }
    if let Some(saved) = obj.get("savedAutoPool").and_then(Value::as_array) {
        let cleaned: Vec<Value> = saved
            .iter()
            .map(|v| text(Some(v)))
            .filter(|s| !s.is_empty())
            .map(Value::String)
            .collect();
        out.insert("savedAutoPool".into(), Value::Array(cleaned));
    }
    Some(Value::Object(out))
}

pub(crate) fn resolve_stored_model_routing(stored: Option<&Value>, providers: &[Value]) -> Value {
    let mut defaults = build_default_model_routing(providers);
    let Some(source) = stored.and_then(Value::as_object) else {
        return defaults;
    };
    if let Some(seed) = source.get("newBotDefaults") {
        defaults["newBotDefaults"] = seed.clone();
    }
    if let Some(src_tiers) = source.get("tiers").and_then(Value::as_object)
        && let Some(dst_tiers) = defaults.get_mut("tiers").and_then(Value::as_object_mut)
    {
        for &tier in TIERS {
            if let Some(val) = src_tiers.get(tier)
                && let Some(cleaned) = clean_tier(val)
            {
                dst_tiers.insert(tier.into(), cleaned);
            }
        }
    }
    if let Some(src_roles) = source.get("roles").and_then(Value::as_object)
        && let Some(dst_roles) = defaults.get_mut("roles").and_then(Value::as_object_mut)
    {
        for &role in MODEL_ROLES {
            if let Some(val) = src_roles.get(role)
                && let Some(cleaned) = clean_role(val)
            {
                dst_roles.insert(role.into(), cleaned);
            }
        }
    }
    let prefer_diff = source.get("verifierPreferDifferentFamily") != Some(&Value::Bool(false));
    defaults["verifierPreferDifferentFamily"] = json!(prefer_diff);
    if let Some(cap) = source
        .get("dailySpendCapUsd")
        .and_then(Value::as_f64)
        .filter(|c| c.is_finite() && *c >= 0.0)
    {
        defaults["dailySpendCapUsd"] = json!(cap);
    }
    if let Some(raw_caps) = source.get("roleSpendCaps").and_then(Value::as_object) {
        let mut caps = Map::new();
        for (role, val) in raw_caps {
            if MODEL_ROLES.contains(&role.as_str())
                && let Some(n) = val.as_f64()
                && n.is_finite()
                && n >= 0.0
            {
                caps.insert(role.clone(), json!(n));
            }
        }
        if !caps.is_empty() {
            defaults["roleSpendCaps"] = Value::Object(caps);
        }
    }
    defaults
}

// ---------------------------------------------------------------------------
// External runtime directory reader
// ---------------------------------------------------------------------------

fn read_routing_runtime_directory(ctx: &ServerContext) -> Vec<Value> {
    let store = RuntimeInstanceStore::new(&ctx.config.data_home);
    let Ok(snapshot) = store.list() else {
        return Vec::new();
    };
    let discovered = discovered_instances(&snapshot);
    let probes = ctx.routing_probes().get_for_revision(snapshot.revision);
    let mut definitions = HashMap::new();
    for manifest in ManifestCatalog::list() {
        definitions.insert(manifest.id.clone(), manifest);
    }

    let mut out = Vec::new();
    for instance in snapshot.instances.iter().chain(discovered.iter()) {
        let settings = &instance.settings;
        let Some(manifest) = definitions.get(&settings.manifest_id) else {
            continue;
        };
        let kind = match manifest.transport {
            RuntimeTransport::PeerNative => "peer",
            RuntimeTransport::CodexAppServer => "codex",
            RuntimeTransport::ClaudeStreamJson => "claude_code",
            RuntimeTransport::AcpStdio => "acp",
        };
        let probe = probes
            .as_ref()
            .and_then(|map| map.get(&settings.instance_id));
        let capabilities = probe.and_then(|p| p.get("capabilities"));
        let family = match kind {
            "codex" => "openai",
            "claude_code" => "anthropic",
            _ => manifest.id.as_str(),
        };
        let mut models: Vec<Value> = if kind == "peer" {
            Vec::new()
        } else {
            let raw_models: Vec<Value> = if let Some(rm) = probe
                .and_then(|p| p.get("routingModels"))
                .and_then(Value::as_array)
                .filter(|a| !a.is_empty())
            {
                rm.clone()
            } else {
                let efforts = capabilities
                    .and_then(|c| c.get("efforts"))
                    .cloned()
                    .unwrap_or_else(|| json!([]));
                capabilities
                    .and_then(|c| c.get("models"))
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(|id| {
                                json!({
                                    "id": id,
                                    "label": id,
                                    "family": family,
                                    "supportsVision": false,
                                    "reasoningEffortLevels": efforts,
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let mut list = vec![json!({
                "id": "default",
                "label": "Engine default",
                "family": family,
                "supportsVision": false,
            })];
            for mut m in raw_models {
                if m.get("id").and_then(Value::as_str) == Some("default") {
                    continue;
                }
                let levels = model_reasoning_levels(&m);
                if let Some(obj) = m.as_object_mut() {
                    obj.insert("reasoningEffortLevels".into(), json!(levels));
                }
                list.push(m);
            }
            list
        };
        let _ = &mut models;
        let ready =
            settings.enabled && probe.and_then(|p| p.get("admitted")) == Some(&Value::Bool(true));
        let probing = settings.enabled && kind != "peer" && probe.is_none();
        let subtitle = probe
            .and_then(|p| p.get("version"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| manifest.short_description.clone());
        out.push(json!({
            "instanceId": if kind == "peer" { PEER_ROUTING_RUNTIME } else { settings.instance_id.as_str() },
            "manifestId": manifest.id,
            "displayName": settings.display_name,
            "kind": kind,
            "ready": ready,
            "probing": probing,
            "subtitle": subtitle,
            "supportsWorker": manifest.capabilities.worker_episode,
            "supportsDirect": manifest.capabilities.direct_chat,
            "models": models,
        }));
    }
    out
}

// ---------------------------------------------------------------------------
// Catalog & role resolution (100% parity with model-routing.ts + model-router.mjs)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct CatalogModel {
    runtime_id: String,
    model_provider_id: String,
    provider_id: String,
    model_id: String,
    family: String,
    tools: bool,
    vision: bool,
    structured: bool,
    context_tokens: u64,
    local: bool,
    supports_worker: bool,
    supports_direct: bool,
    reasoning_effort: Option<String>,
    reasoning_effort_levels: Vec<String>,
    supports_fast_mode: bool,
}

#[derive(Clone)]
pub(crate) struct WorkerInfo {
    runtime_id: String,
    family: String,
    provider_id: String,
    model_provider_id: String,
}

pub(crate) struct RoleResolution {
    pub(crate) ok: bool,
    pub(crate) runtime_id: String,
    pub(crate) model_provider_id: String,
    pub(crate) model_id: String,
    pub(crate) provider_id: String,
    pub(crate) family: String,
    pub(crate) reasoning_effort: Option<String>,
    pub(crate) fast_mode: bool,
    pub(crate) source: Option<String>,
    pub(crate) reason: Option<String>,
    pub(crate) missing: Option<String>,
    pub(crate) spend_exceeded: bool,
    pub(crate) same_family_as_worker: Option<bool>,
    pub(crate) cross_source: Option<&'static str>,
    pub(crate) peer_core_fallback: bool,
}

fn build_catalog(providers: &[Value], runtimes: &[Value]) -> Vec<CatalogModel> {
    let mut catalog = Vec::new();
    for p in providers.iter().filter(|p| is_routable_provider(p)) {
        let mp_id = text(p.get("id"));
        let prov_id = {
            let g = text(p.get("groupId"));
            if g.is_empty() { mp_id.clone() } else { g }
        };
        let model_id = {
            let m = text(p.get("model"));
            if m.is_empty() { mp_id.clone() } else { m }
        };
        let default_eff = model_default_reasoning_effort(p).or_else(|| {
            let s = text(p.get("reasoningEffort"));
            (!s.is_empty()).then_some(s)
        });
        let tools = p.get("supportsTools") != Some(&Value::Bool(false))
            && p.get("capabilities").and_then(|c| c.get("toolUse")) != Some(&Value::Bool(false));
        let context = p
            .get("contextWindow")
            .and_then(Value::as_u64)
            .filter(|&n| n > 0)
            .unwrap_or(UNKNOWN_CONTEXT_TOKENS);
        catalog.push(CatalogModel {
            runtime_id: PEER_ROUTING_RUNTIME.to_owned(),
            model_provider_id: mp_id,
            provider_id: prov_id,
            model_id,
            family: provider_family(p),
            tools,
            vision: p.get("supportsVision") == Some(&Value::Bool(true)),
            structured: p.get("supportsStructured") != Some(&Value::Bool(false)),
            context_tokens: context,
            local: p.get("local") == Some(&Value::Bool(true)),
            supports_worker: true,
            supports_direct: true,
            reasoning_effort: default_eff,
            reasoning_effort_levels: model_reasoning_levels(p),
            supports_fast_mode: model_supports_fast_mode(p),
        });
    }
    for rt in runtimes {
        if rt.get("ready") != Some(&Value::Bool(true)) {
            continue;
        }
        let instance_id = text(rt.get("instanceId"));
        if instance_id.is_empty() || instance_id == PEER_ROUTING_RUNTIME {
            continue;
        }
        let supports_worker = rt.get("supportsWorker") != Some(&Value::Bool(false));
        let supports_direct = rt.get("supportsDirect") != Some(&Value::Bool(false));
        if let Some(models) = rt.get("models").and_then(Value::as_array) {
            for m in models {
                let mid = text(m.get("id"));
                if mid.is_empty() {
                    continue;
                }
                catalog.push(CatalogModel {
                    runtime_id: instance_id.clone(),
                    model_provider_id: format!("{instance_id}::{mid}"),
                    provider_id: instance_id.clone(),
                    model_id: mid,
                    family: text(m.get("family")),
                    tools: true,
                    vision: m.get("supportsVision") == Some(&Value::Bool(true)),
                    structured: false,
                    context_tokens: UNKNOWN_CONTEXT_TOKENS,
                    local: false,
                    supports_worker,
                    supports_direct,
                    reasoning_effort: m
                        .get("defaultReasoningEffort")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    reasoning_effort_levels: model_reasoning_levels(m),
                    supports_fast_mode: m["supportsFastMode"] == true,
                });
            }
        }
    }
    catalog
}

fn role_needs(role: &str) -> (bool, bool, bool, u64) {
    match role {
        "project_agent" | "session_worker" | "verifier" | "objective_probe" => {
            (true, false, false, 0)
        }
        "explorer" => (true, false, false, EXPLORER_MIN_CONTEXT),
        "visual_verifier" => (false, true, false, 0),
        "memory_curator" => (false, false, true, 0),
        "compactor" | "input_predictor" => (false, false, false, 1),
        _ => (false, false, false, 0),
    }
}

fn meets_capability(
    model: &CatalogModel,
    (tools, vision, structured, min_ctx): (bool, bool, bool, u64),
) -> bool {
    if tools && !model.tools {
        return false;
    }
    if vision && !model.vision {
        return false;
    }
    if structured && !model.structured {
        return false;
    }
    min_ctx == 0 || model.context_tokens >= min_ctx
}

fn missing_text(role: &str, reason: &str) -> String {
    match reason {
        "fast_mode" => "所选连接不支持快速通道，请选择正常通道或支持的连接".into(),
        "reasoning" => "所选模型不支持该推理强度".into(),
        "auto_pool" => "所选模型不在自动池内".into(),
        "spend_cap_reached" => "该角色已达到今日花费上限".into(),
        "empty" => "没有可用的模型".into(),
        "capability" if role == "visual_verifier" => "没有能看图的模型".into(),
        "capability" => "没有满足该角色能力要求的模型".into(),
        "scope" => "本项目的模型范围里没有满足该角色要求的模型".into(),
        _ => "没有可用的模型".into(),
    }
}

fn same_family(model: &CatalogModel, worker: Option<&WorkerInfo>) -> bool {
    let Some(w) = worker else {
        return false;
    };
    if !w.family.is_empty() {
        return model.family == w.family;
    }
    if !w.provider_id.is_empty() {
        return model.provider_id == w.provider_id;
    }
    model.model_provider_id == w.model_provider_id
}

fn cross_source(model: &CatalogModel, worker: Option<&WorkerInfo>) -> Option<&'static str> {
    let w = worker?;
    if model.runtime_id != w.runtime_id {
        return Some("engine");
    }
    Some(if same_family(model, Some(w)) {
        "same"
    } else {
        "family"
    })
}

fn cap_for(routing: &Value, role: &str) -> Option<f64> {
    if let Some(n) = routing
        .get("roleSpendCaps")
        .and_then(|c| c.get(role))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v >= 0.0)
    {
        return Some(n);
    }
    routing
        .get("dailySpendCapUsd")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v >= 0.0)
}

fn fail_resolution(role: &str, reason: &str, spend_exceeded: bool) -> RoleResolution {
    RoleResolution {
        ok: false,
        runtime_id: String::new(),
        model_provider_id: String::new(),
        model_id: String::new(),
        provider_id: String::new(),
        family: String::new(),
        reasoning_effort: None,
        fast_mode: false,
        source: None,
        reason: Some(reason.to_owned()),
        missing: Some(missing_text(role, reason)),
        spend_exceeded,
        same_family_as_worker: None,
        cross_source: None,
        peer_core_fallback: false,
    }
}

pub(crate) fn resolve_role_route(
    role: &str,
    providers: &[Value],
    runtimes: &[Value],
    stored_routing: Option<&Value>,
    spent_usd: Option<f64>,
    worker_model: Option<&WorkerInfo>,
) -> RoleResolution {
    let routing = resolve_stored_model_routing(stored_routing, providers);
    let catalog = build_catalog(providers, runtimes);
    let default_peer_id = providers
        .iter()
        .filter(|p| is_routable_provider(p))
        .find(|p| p.get("isDefault") == Some(&Value::Bool(true)))
        .or_else(|| providers.iter().find(|p| is_routable_provider(p)))
        .map(|p| text(p.get("id")));

    let spend_exceeded = match (cap_for(&routing, role), spent_usd) {
        (Some(cap), Some(spent)) if spent.is_finite() => spent >= cap,
        _ => false,
    };
    if spend_exceeded && !is_essential_role(role) {
        return fail_resolution(role, "spend_cap_reached", true);
    }

    let Some(setting) = routing.get("roles").and_then(|r| r.get(role)) else {
        return fail_resolution(role, "empty", spend_exceeded);
    };
    let mode = setting.get("mode").and_then(Value::as_str).unwrap_or("");
    let tier_name = if mode == "tier" {
        setting.get("tier").and_then(Value::as_str)
    } else {
        None
    };
    let tier_binding = tier_name.and_then(|t| routing.get("tiers").and_then(|m| m.get(t)));
    let use_targets = tier_binding.is_some_and(|b| {
        b.get("primaryTarget").is_some_and(Value::is_object)
            || b.get("fallbackTargets").is_some_and(Value::is_array)
    }) || (mode == "fixed"
        && setting.get("target").is_some_and(Value::is_object));

    let prefer_different = role == "verifier"
        && routing.get("verifierPreferDifferentFamily") == Some(&Value::Bool(true));

    if use_targets {
        let targets: Vec<Value> = if mode == "fixed" {
            setting
                .get("target")
                .filter(|v| v.is_object())
                .cloned()
                .into_iter()
                .collect()
        } else if let Some(b) = tier_binding {
            tier_routing_targets(b)
        } else {
            Vec::new()
        };
        let peer_only = is_peer_only_role(role);
        let peer_core_fallback = peer_only
            && mode == "tier"
            && targets
                .first()
                .is_some_and(|t| routing_runtime_id(t) != PEER_ROUTING_RUNTIME);
        let mut needs = role_needs(role);
        if tier_name == Some("vision") {
            needs.1 = true;
        }
        let mut available: Vec<(Value, bool)> = targets.into_iter().map(|t| (t, false)).collect();
        if peer_core_fallback {
            let mut peer_models: Vec<&CatalogModel> = catalog
                .iter()
                .filter(|m| m.runtime_id == PEER_ROUTING_RUNTIME)
                .collect();
            peer_models.sort_by_key(|m| {
                if Some(m.model_provider_id.as_str()) == default_peer_id.as_deref() {
                    0
                } else {
                    1
                }
            });
            for pm in peer_models {
                available.push((json!({ "modelId": pm.model_provider_id }), true));
            }
        }

        let mut rejection = "empty";
        let mut candidates: Vec<(&CatalogModel, Option<String>, bool)> = Vec::new();
        for (target, use_defaults) in &available {
            let rid = routing_runtime_id(target);
            if peer_only && rid != PEER_ROUTING_RUNTIME {
                continue;
            }
            let peer = rid == PEER_ROUTING_RUNTIME;
            let target_mid = {
                let m = text(target.get("modelId"));
                if m.is_empty() {
                    "default".to_owned()
                } else {
                    m
                }
            };
            let Some(model) = catalog.iter().find(|entry| {
                entry.runtime_id == rid
                    && if peer {
                        entry.model_provider_id == target_mid
                    } else {
                        entry.model_id == target_mid
                    }
            }) else {
                continue;
            };
            if !meets_capability(model, needs)
                || (role == "project_agent" && !model.supports_direct)
                || (role != "project_agent" && !peer_only && !model.supports_worker)
            {
                rejection = "capability";
                continue;
            }
            let effort = if *use_defaults {
                None
            } else if let Some(role_eff) = setting.get("reasoningEffort") {
                role_eff.as_str().map(str::to_owned)
            } else {
                target
                    .get("reasoningEffort")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            };
            let fast_mode = !*use_defaults
                && setting
                    .get("fastMode")
                    .and_then(Value::as_bool)
                    .or_else(|| target.get("fastMode").and_then(Value::as_bool))
                    .unwrap_or(false);
            if let Some(ref eff) = effort
                && !model.reasoning_effort_levels.iter().any(|l| l == eff)
            {
                rejection = "reasoning";
                continue;
            }
            if fast_mode && !model.supports_fast_mode {
                rejection = "fast_mode";
                continue;
            }
            candidates.push((model, effort, fast_mode));
        }

        if candidates.is_empty() {
            return fail_resolution(role, rejection, spend_exceeded);
        }
        if prefer_different {
            candidates.sort_by_key(|(m, _, _)| {
                if cross_source(m, worker_model) == Some("same") {
                    1
                } else {
                    0
                }
            });
        }
        let (chosen, eff, fast_mode) = candidates.remove(0);
        let final_eff = eff.or_else(|| chosen.reasoning_effort.clone());
        return RoleResolution {
            ok: true,
            runtime_id: chosen.runtime_id.clone(),
            model_provider_id: chosen.model_provider_id.clone(),
            model_id: chosen.model_id.clone(),
            provider_id: chosen.provider_id.clone(),
            family: chosen.family.clone(),
            reasoning_effort: final_eff,
            fast_mode,
            source: Some(if mode == "auto" { "auto" } else { "global" }.to_owned()),
            reason: None,
            missing: None,
            spend_exceeded,
            same_family_as_worker: (role == "verifier").then(|| same_family(chosen, worker_model)),
            cross_source: if role == "verifier" {
                cross_source(chosen, worker_model)
            } else {
                None
            },
            peer_core_fallback,
        };
    }

    // Legacy ID-based peer resolution
    let ids: Vec<String> = match mode {
        "fixed" => {
            let id = text(setting.get("modelProviderId"));
            if id.is_empty() { Vec::new() } else { vec![id] }
        }
        "auto" => setting
            .get("pool")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|v| text(Some(v)))
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default(),
        "tier" => {
            if let Some(b) = tier_binding {
                let mut v = Vec::new();
                let p = text(b.get("primary"));
                if !p.is_empty() {
                    v.push(p);
                }
                if let Some(fbs) = b.get("fallbacks").and_then(Value::as_array) {
                    for fb in fbs {
                        let s = text(Some(fb));
                        if !s.is_empty() {
                            v.push(s);
                        }
                    }
                }
                v
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    };
    if ids.is_empty() {
        return fail_resolution(role, "empty", spend_exceeded);
    }
    let needs = role_needs(role);
    let mut eligible: Vec<&CatalogModel> = Vec::new();
    let mut cap_reject = false;
    for id in &ids {
        if let Some(model) = catalog
            .iter()
            .find(|m| m.runtime_id == PEER_ROUTING_RUNTIME && m.model_provider_id == *id)
        {
            if meets_capability(model, needs) {
                eligible.push(model);
            } else {
                cap_reject = true;
            }
        }
    }
    if eligible.is_empty() {
        let reason = if cap_reject { "capability" } else { "empty" };
        return fail_resolution(role, reason, spend_exceeded);
    }
    if prefer_different {
        eligible.sort_by_key(|m| {
            if cross_source(m, worker_model) == Some("same") {
                1
            } else {
                0
            }
        });
    }
    let chosen = eligible[0];

    let tier_eff = tier_binding.and_then(|b| {
        b.get("primaryTarget")
            .and_then(|pt| pt.get("reasoningEffort"))
            .or_else(|| b.get("reasoningEffort"))
            .and_then(Value::as_str)
            .map(str::to_owned)
    });
    let req_eff = match setting.get("reasoningEffort") {
        Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        _ => tier_eff,
    };
    let fast_mode = setting
        .get("fastMode")
        .and_then(Value::as_bool)
        .or_else(|| {
            tier_binding.and_then(|b| {
                b.get("primaryTarget")
                    .and_then(|pt| pt.get("fastMode"))
                    .or_else(|| b.get("fastMode"))
                    .and_then(Value::as_bool)
            })
        })
        .unwrap_or(false);

    if let Some(ref eff) = req_eff
        && !chosen.reasoning_effort_levels.iter().any(|l| l == eff)
    {
        return fail_resolution(role, "reasoning", spend_exceeded);
    }
    if fast_mode && !chosen.supports_fast_mode {
        return fail_resolution(role, "fast_mode", spend_exceeded);
    }

    RoleResolution {
        ok: true,
        runtime_id: chosen.runtime_id.clone(),
        model_provider_id: chosen.model_provider_id.clone(),
        model_id: chosen.model_id.clone(),
        provider_id: chosen.provider_id.clone(),
        family: chosen.family.clone(),
        reasoning_effort: req_eff.or_else(|| chosen.reasoning_effort.clone()),
        fast_mode,
        source: Some(if mode == "auto" { "auto" } else { "global" }.to_owned()),
        reason: None,
        missing: None,
        spend_exceeded,
        same_family_as_worker: (role == "verifier").then(|| same_family(chosen, worker_model)),
        cross_source: if role == "verifier" && worker_model.is_some() {
            cross_source(chosen, worker_model)
        } else {
            None
        },
        peer_core_fallback: false,
    }
}

// ---------------------------------------------------------------------------
// Describe, validate, and update helpers
// ---------------------------------------------------------------------------

fn describe_model_routing(
    stored: Option<&Value>,
    providers: &[Value],
    runtimes: &[Value],
) -> Value {
    let projected: Vec<Value> = providers
        .iter()
        .filter_map(project_routing_menu_option)
        .collect();
    let projected_ids: HashSet<String> = projected
        .iter()
        .filter_map(|p| p.get("id").and_then(Value::as_str).map(str::to_owned))
        .collect();
    let usable: Vec<Value> = providers
        .iter()
        .filter(|p| {
            p.get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| projected_ids.contains(id))
        })
        .cloned()
        .collect();
    let mut routing = resolve_stored_model_routing(stored, &usable);

    if let Some(tiers) = routing.get_mut("tiers").and_then(Value::as_object_mut) {
        for (_, binding) in tiers.iter_mut() {
            if binding.get("primaryTarget").is_some_and(Value::is_object) {
                continue;
            }
            let mut targets = tier_routing_targets(binding);
            if !targets.is_empty() {
                let primary_target = targets.remove(0);
                if let Some(obj) = binding.as_object_mut() {
                    obj.insert("primaryTarget".into(), primary_target);
                    obj.insert("fallbackTargets".into(), Value::Array(targets));
                }
            }
        }
    }
    if let Some(roles) = routing.get_mut("roles").and_then(Value::as_object_mut) {
        for (_, setting) in roles.iter_mut() {
            if setting.get("mode").and_then(Value::as_str) == Some("fixed")
                && !setting.get("target").is_some_and(Value::is_object)
            {
                let mp = text(setting.get("modelProviderId"));
                if !mp.is_empty() {
                    let mut target = json!({
                        "runtimeId": PEER_ROUTING_RUNTIME,
                        "modelId": mp,
                    });
                    if let Some(eff) = setting.get("reasoningEffort") {
                        target["reasoningEffort"] = eff.clone();
                    }
                    if let Some(fm) = setting.get("fastMode") {
                        target["fastMode"] = fm.clone();
                    }
                    if let Some(obj) = setting.as_object_mut() {
                        obj.insert("target".into(), target);
                    }
                }
            }
        }
    }

    let peer_models: Vec<Value> = projected
        .iter()
        .map(|model| {
            let mid = text(model.get("id"));
            let prov = usable
                .iter()
                .find(|p| p.get("id").and_then(Value::as_str) == Some(mid.as_str()));
            let family = prov
                .and_then(|p| p.get("providerType").and_then(Value::as_str))
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| text(model.get("groupId")));
            let mut m = model.clone();
            if let Some(obj) = m.as_object_mut() {
                obj.insert("family".into(), Value::String(family));
                obj.insert(
                    "supportsFastMode".into(),
                    json!(prov.is_some_and(model_supports_fast_mode)),
                );
            }
            m
        })
        .collect();

    let mut all_runtimes = vec![json!({
        "instanceId": PEER_ROUTING_RUNTIME,
        "manifestId": "peer",
        "displayName": "Peer Core",
        "kind": "peer",
        "ready": !projected.is_empty(),
        "subtitle": "Peer",
        "models": peer_models,
    })];
    for rt in runtimes {
        if rt.get("kind").and_then(Value::as_str) != Some("peer") {
            all_runtimes.push(rt.clone());
        }
    }

    json!({
        "routing": routing,
        "providers": projected,
        "singleModel": projected.len() <= 1,
        "runtimes": all_runtimes,
    })
}

fn validate_target(
    target: &Value,
    providers: &[Value],
    runtimes: &[Value],
    vision: bool,
) -> Result<(), RpcError> {
    let Some(obj) = target.as_object() else {
        return Err(RpcError::invalid_params("INVALID_MODEL_ROUTING"));
    };
    if let Some(r) = obj.get("runtimeId")
        && !r.is_string()
    {
        return Err(RpcError::invalid_params("INVALID_MODEL_ROUTING"));
    }
    if let Some(m) = obj.get("modelId")
        && !m.is_string()
    {
        return Err(RpcError::invalid_params("INVALID_MODEL_ROUTING"));
    }
    if let Some(eff) = obj.get("reasoningEffort")
        && !eff.is_null()
        && !eff.as_str().is_some_and(is_model_reasoning_effort)
    {
        return Err(RpcError::invalid_params("INVALID_REASONING_EFFORT"));
    }
    if let Some(fm) = obj.get("fastMode")
        && !fm.is_boolean()
    {
        return Err(RpcError::invalid_params("INVALID_FAST_MODE"));
    }
    let rid = routing_runtime_id(target);
    let peer = rid == PEER_ROUTING_RUNTIME;
    let mid = text(obj.get("modelId"));
    if peer && mid.is_empty() {
        return Err(RpcError::invalid_params("INVALID_MODEL_ROUTING"));
    }
    if !peer {
        return Err(RpcError::invalid_request("MODEL_SOURCE_UNVERIFIABLE"));
    }
    let provider = if peer {
        providers.iter().find(|p| {
            p.get("id").and_then(Value::as_str) == Some(mid.as_str())
                && p["enabled"] != false
                && p["model"].as_str().is_some_and(|m| !m.trim().is_empty())
        })
    } else {
        None
    };
    let ext_model = if !peer {
        let lookup = if mid.is_empty() {
            "default"
        } else {
            mid.as_str()
        };
        runtimes
            .iter()
            .find(|r| r.get("instanceId").and_then(Value::as_str) == Some(rid.as_str()))
            .and_then(|r| r.get("models").and_then(Value::as_array))
            .and_then(|ms| {
                ms.iter()
                    .find(|m| m.get("id").and_then(Value::as_str) == Some(lookup))
            })
    } else {
        None
    };
    if obj.get("fastMode") == Some(&Value::Bool(true))
        && ((peer && provider.is_some_and(|p| !model_supports_fast_mode(p)))
            || (!peer && ext_model.is_some_and(|m| m["supportsFastMode"] != true)))
    {
        return Err(RpcError::invalid_params("INVALID_FAST_MODE"));
    }
    let model = if peer { provider } else { ext_model };
    let Some(model) = model else {
        return Err(RpcError::invalid_params("MODEL_TARGET_CHANGED"));
    };
    if vision && model.get("supportsVision") != Some(&Value::Bool(true)) {
        return Err(RpcError::invalid_params("INVALID_MODEL_ROUTING"));
    }
    if let Some(eff) = obj.get("reasoningEffort").and_then(Value::as_str) {
        let levels = model_reasoning_levels(model);
        if !levels.iter().any(|l| l == eff) {
            return Err(RpcError::invalid_params("INVALID_REASONING_EFFORT"));
        }
    }
    Ok(())
}

fn read_today_role_spend(data_home: &Path) -> HashMap<String, f64> {
    let mut totals: HashMap<String, f64> = HashMap::new();
    let file = data_home.join("usage").join("requests.jsonl");
    let Ok(f) = fs::File::open(file) else {
        return totals;
    };
    let now_local = Local::now();
    let midnight_local = Local
        .from_local_datetime(&now_local.date_naive().and_hms_opt(0, 0, 0).unwrap())
        .earliest()
        .map(|dt| dt.with_timezone(&Utc));
    let Some(since_utc) = midnight_local else {
        return totals;
    };
    let reader = BufReader::new(f);
    for line in reader.lines().take(20_000).flatten() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(row) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let Some(at_str) = row.get("at").and_then(Value::as_str) else {
            continue;
        };
        let Ok(at) = DateTime::parse_from_rfc3339(at_str) else {
            continue;
        };
        if at.with_timezone(&Utc) < since_utc {
            continue;
        }
        let Some(cost) = row
            .get("estimatedCostUsd")
            .and_then(Value::as_f64)
            .filter(|c| c.is_finite())
        else {
            continue;
        };
        let role = row
            .get("role")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("unknown");
        *totals.entry(role.to_owned()).or_insert(0.0) += cost;
    }
    totals
}

// ---------------------------------------------------------------------------
// Public RPC Handlers
// ---------------------------------------------------------------------------

pub(crate) async fn handle_get(ctx: &ServerContext) -> Result<Value, RpcError> {
    let home = ctx.config.data_home.clone();
    let providers = peer_runtime::model_config::crud::list_providers(&ctx.config.data_home)
        .map_err(|_| RpcError::internal_error("MODEL_CONFIG_UNAVAILABLE"))?;
    let runtimes = read_routing_runtime_directory(ctx);
    let settings = tokio::task::spawn_blocking(move || read_settings(&home))
        .await
        .map_err(|_| RpcError::internal_error("model_routing.get read failed"))??;
    Ok(describe_model_routing(
        settings.get("modelRouting"),
        &providers,
        &runtimes,
    ))
}

fn routing_stamp(ctx: &ServerContext, revision: &str, raw: &Map<String, Value>) -> String {
    use sha2::{Digest, Sha256};
    let mut value = json!([
        revision,
        raw.contains_key("modelRouting"),
        raw.get("modelRouting")
    ]);
    value.sort_all_objects();
    format!(
        "{:x}",
        Sha256::new()
            .chain_update(ctx.edit_scope.as_bytes())
            .chain_update(value.to_string())
            .finalize()
    )
}
pub(crate) fn edit_revision(ctx: &ServerContext, revision: &str) -> Result<String, RpcError> {
    let raw = crate::settings_rpc::edits::document(&ctx.config.data_home)?;
    Ok(routing_stamp(ctx, revision, &raw))
}
pub(crate) async fn handle_apply(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let input: peer_contract::params::RoutingChanges = serde_json::from_value(params)
        .map_err(|_| RpcError::invalid_params("INVALID_MODEL_ROUTING"))?;
    let partial = serde_json::to_value(input.patch)
        .map_err(|_| RpcError::invalid_params("INVALID_MODEL_ROUTING"))?;
    update(ctx, partial, Some(input.expected)).await
}
pub(crate) async fn handle_update(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    update(ctx, params, None).await
}
async fn update(
    ctx: &ServerContext,
    params: Value,
    expected: Option<String>,
) -> Result<Value, RpcError> {
    let partial = params
        .get("partial")
        .and_then(Value::as_object)
        .or_else(|| params.as_object())
        .cloned()
        .ok_or_else(|| RpcError::invalid_params("INVALID_MODEL_ROUTING"))?;
    if expected.is_none()
        && ["newBotDefaults", "tiers", "roles"]
            .iter()
            .any(|k| partial.contains_key(*k))
    {
        return Err(RpcError::invalid_request("CONDITIONAL_EDIT_REQUIRED"));
    }
    let runtimes = read_routing_runtime_directory(ctx);
    let (description, change) = commit_routing(ctx, partial, expected.as_deref(), runtimes)?;
    if let Some((update, next)) = change {
        broadcast_settings_changed(ctx, update, &next).await;
    }
    Ok(description)
}

type RoutingCommit = (Value, Option<(Map<String, Value>, Value)>);
fn commit_routing(
    ctx: &ServerContext,
    partial: Map<String, Value>,
    expected: Option<&str>,
    runtimes: Vec<Value>,
) -> Result<RoutingCommit, RpcError> {
    // Model before settings, both zero-wait. Neither lock crosses an await,
    // a notification or discovery. Only the settings file is replaced.
    let home = &ctx.config.data_home;
    let model = peer_store::ModelConfigStore::new(home)
        .begin(std::time::Duration::ZERO, None)
        .map_err(|e| RpcError::internal_error(e.code()))?;
    let lock = peer_store::DirectoryLock::acquire_settings(home, std::time::Duration::ZERO)
        .map_err(|e| RpcError::internal_error(e.code()))?;
    let mut settings = crate::settings_rpc::edits::document(home)?;
    if expected
        .is_some_and(|e| e != routing_stamp(ctx, &model.snapshot().source_revision, &settings))
    {
        return Err(RpcError::invalid_request("MODEL_TARGET_CHANGED"));
    }
    let providers = peer_runtime::model_config::crud::list_providers(home)
        .map_err(|_| RpcError::internal_error("MODEL_CONFIG_UNAVAILABLE"))?;
    let current = settings
        .get("modelRouting")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut next = current.clone();

    if let Some(raw) = partial.get("newBotDefaults") {
        let seed: peer_protocol::model_routing::NewBotDefaults =
            serde_json::from_value(raw.clone())
                .map_err(|_| RpcError::invalid_params("INVALID_MODEL_ROUTING"))?;
        let previous = current
            .get("newBotDefaults")
            .cloned()
            .map(serde_json::from_value::<peer_protocol::model_routing::NewBotDefaults>)
            .transpose()
            .map_err(|_| RpcError::invalid_params("INVALID_MODEL_ROUTING"))?
            .unwrap_or_default();
        if seed.primary_target.is_none() && !seed.fallback_targets.is_empty() {
            return Err(RpcError::invalid_params("INVALID_MODEL_ROUTING"));
        }
        for (target, prior) in seed
            .primary_target
            .iter()
            .map(|t| (t, previous.primary_target.as_ref()))
            .chain(
                seed.fallback_targets
                    .iter()
                    .enumerate()
                    .map(|(i, t)| (t, previous.fallback_targets.get(i))),
            )
        {
            if Some(target) == prior {
                continue;
            }
            let value = json!(target);
            if normalize_routing_target(&value).is_none() {
                return Err(RpcError::invalid_params("INVALID_MODEL_ROUTING"));
            }
            validate_target(&value, &providers, &runtimes, false)?;
        }
        next.insert("newBotDefaults".into(), json!(seed));
    }
    if let Some(p_tiers) = partial.get("tiers").and_then(Value::as_object) {
        let mut tiers = current
            .get("tiers")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for (k, v) in p_tiers {
            tiers.insert(k.clone(), v.clone());
        }
        next.insert("tiers".into(), Value::Object(tiers));
    }
    if let Some(p_roles) = partial.get("roles").and_then(Value::as_object) {
        let mut roles = current
            .get("roles")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for (k, v) in p_roles {
            if v.is_null() {
                roles.remove(k);
            } else {
                roles.insert(k.clone(), v.clone());
            }
        }
        next.insert("roles".into(), Value::Object(roles));
    }
    if let Some(Value::Bool(v)) = partial.get("verifierPreferDifferentFamily") {
        next.insert("verifierPreferDifferentFamily".into(), json!(*v));
    }
    if let Some(cap) = partial
        .get("dailySpendCapUsd")
        .and_then(Value::as_f64)
        .filter(|c| c.is_finite() && *c >= 0.0)
    {
        next.insert("dailySpendCapUsd".into(), json!(cap));
    }
    if let Some(p_caps) = partial.get("roleSpendCaps").and_then(Value::as_object) {
        let mut caps = current
            .get("roleSpendCaps")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for (role, val) in p_caps {
            if val.is_null() || val.as_str() == Some("") {
                caps.remove(role);
            } else if let Some(n) = val.as_f64()
                && n.is_finite()
                && n >= 0.0
            {
                caps.insert(role.clone(), json!(n));
            }
        }
        if caps.is_empty() {
            next.remove("roleSpendCaps");
        } else {
            next.insert("roleSpendCaps".into(), Value::Object(caps));
        }
    }

    let default_provider_id = providers
        .iter()
        .filter(|p| is_routable_provider(p))
        .find(|p| p.get("isDefault") == Some(&Value::Bool(true)))
        .or_else(|| providers.iter().find(|p| is_routable_provider(p)))
        .map(|p| text(p.get("id")))
        .unwrap_or_default();

    // Validate & write compatible targets for tiers
    if let Some(p_tiers) = partial.get("tiers").and_then(Value::as_object) {
        for (tier, binding) in p_tiers {
            let Some(b_obj) = binding.as_object() else {
                return Err(RpcError::invalid_params("INVALID_MODEL_ROUTING"));
            };
            if b_obj.contains_key("primaryTarget") || b_obj.contains_key("fallbackTargets") {
                if let Some(fb) = b_obj.get("fallbackTargets")
                    && !fb.is_array()
                {
                    return Err(RpcError::invalid_params("INVALID_MODEL_ROUTING"));
                }
                let targets = tier_routing_targets(binding);
                for t in &targets {
                    validate_target(t, &providers, &runtimes, tier == "vision")?;
                }
                let peer_targets: Vec<&Value> = targets
                    .iter()
                    .filter(|t| routing_runtime_id(t) == PEER_ROUTING_RUNTIME)
                    .collect();
                let preferred = peer_targets.first().copied();
                let mut clean_binding = b_obj.clone();
                clean_binding.remove("reasoningEffort");
                clean_binding.remove("fastMode");
                let primary_id = preferred
                    .map(|p| text(p.get("modelId")))
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        let p = text(b_obj.get("primary"));
                        (!p.is_empty()).then_some(p)
                    })
                    .unwrap_or_else(|| default_provider_id.clone());
                let mut seen_fb = HashSet::new();
                let mut fb_ids = Vec::new();
                for pt in peer_targets.into_iter().skip(1) {
                    let mid = text(pt.get("modelId"));
                    if !mid.is_empty() && seen_fb.insert(mid.clone()) {
                        fb_ids.push(Value::String(mid));
                    }
                }
                clean_binding.insert("primary".into(), Value::String(primary_id));
                clean_binding.insert("fallbacks".into(), Value::Array(fb_ids));
                if let Some(pref) = preferred {
                    if let Some(eff) = pref.get("reasoningEffort").filter(|v| !v.is_null()) {
                        clean_binding.insert("reasoningEffort".into(), eff.clone());
                    }
                    if let Some(fm) = pref.get("fastMode").and_then(Value::as_bool) {
                        clean_binding.insert("fastMode".into(), json!(fm));
                    }
                }
                if let Some(tiers_map) = next.get_mut("tiers").and_then(Value::as_object_mut) {
                    tiers_map.insert(tier.clone(), Value::Object(clean_binding));
                }
            } else {
                if let Some(eff) = b_obj.get("reasoningEffort")
                    && !eff.as_str().is_some_and(is_model_reasoning_effort)
                {
                    return Err(RpcError::invalid_params("INVALID_REASONING_EFFORT"));
                }
                if let Some(fm) = b_obj.get("fastMode")
                    && !fm.is_boolean()
                {
                    return Err(RpcError::invalid_params("INVALID_FAST_MODE"));
                }
                let mut ids = Vec::new();
                let p = text(b_obj.get("primary"));
                if !p.is_empty() {
                    ids.push(p);
                }
                if let Some(fbs) = b_obj.get("fallbacks").and_then(Value::as_array) {
                    for fb in fbs {
                        let s = text(Some(fb));
                        if !s.is_empty() {
                            ids.push(s);
                        }
                    }
                }
                for id in ids {
                    let Some(prov) = providers.iter().find(|p| {
                        p.get("id").and_then(Value::as_str) == Some(id.as_str())
                            && is_routable_provider(p)
                    }) else {
                        return Err(RpcError::invalid_params("MODEL_TARGET_CHANGED"));
                    };
                    if let Some(eff) = b_obj.get("reasoningEffort").and_then(Value::as_str)
                        && !model_reasoning_levels(prov).iter().any(|l| l == eff)
                    {
                        return Err(RpcError::invalid_params("INVALID_REASONING_EFFORT"));
                    }
                    if b_obj.get("fastMode") == Some(&Value::Bool(true))
                        && !model_supports_fast_mode(prov)
                    {
                        return Err(RpcError::invalid_params("INVALID_FAST_MODE"));
                    }
                }
            }
        }
    }

    // Validate roles
    if let Some(p_roles) = partial.get("roles").and_then(Value::as_object) {
        for (role, setting) in p_roles {
            if setting.is_null() {
                continue;
            }
            let Some(s_obj) = setting.as_object() else {
                return Err(RpcError::invalid_params("INVALID_MODEL_ROUTING"));
            };
            if s_obj.get("mode").and_then(Value::as_str) == Some("fixed")
                && s_obj.get("target").is_none_or(Value::is_null)
            {
                let id = text(s_obj.get("modelProviderId"));
                if !providers
                    .iter()
                    .any(|p| p["id"] == id && is_routable_provider(p))
                {
                    return Err(RpcError::invalid_params("MODEL_TARGET_CHANGED"));
                }
            }
            if s_obj.get("mode").and_then(Value::as_str) == Some("fixed")
                && let Some(target) = s_obj.get("target")
                && !target.is_null()
            {
                validate_target(target, &providers, &runtimes, role == "visual_verifier")?;
                let is_peer = routing_runtime_id(target) == PEER_ROUTING_RUNTIME;
                if is_peer_only_role(role) && !is_peer {
                    return Err(RpcError::invalid_params("INVALID_MODEL_ROUTING"));
                }
                let mut compat = s_obj.clone();
                let mp = if is_peer {
                    text(target.get("modelId"))
                } else {
                    let existing = text(s_obj.get("modelProviderId"));
                    if existing.is_empty() {
                        default_provider_id.clone()
                    } else {
                        existing
                    }
                };
                compat.insert("modelProviderId".into(), Value::String(mp));
                if let Some(roles_map) = next.get_mut("roles").and_then(Value::as_object_mut) {
                    roles_map.insert(role.clone(), Value::Object(compat));
                }
            }
            if let Some(eff) = s_obj.get("reasoningEffort")
                && !eff.is_null()
                && !eff.as_str().is_some_and(is_model_reasoning_effort)
            {
                return Err(RpcError::invalid_params("INVALID_REASONING_EFFORT"));
            }
            if let Some(fm) = s_obj.get("fastMode")
                && !fm.is_boolean()
            {
                return Err(RpcError::invalid_params("INVALID_FAST_MODE"));
            }
            let next_val = Value::Object(next.clone());
            let trial =
                resolve_role_route(role, &providers, &runtimes, Some(&next_val), None, None);
            if !trial.ok {
                if trial.reason.as_deref() == Some("reasoning") {
                    return Err(RpcError::invalid_params("INVALID_REASONING_EFFORT"));
                }
                if trial.reason.as_deref() == Some("fast_mode") {
                    return Err(RpcError::invalid_params("INVALID_FAST_MODE"));
                }
            }
        }
    }

    let next_val = Value::Object(next);
    let current_val = Value::Object(current);
    let change = if next_val != current_val {
        let mut update_map = Map::new();
        update_map.insert("modelRouting".into(), next_val.clone());
        settings.insert("modelRouting".into(), next_val.clone());
        let doc = Value::Object(settings);
        crate::settings_rpc::write_settings_locked(
            &lock,
            &crate::settings_rpc::settings_path(home),
            &doc,
        )?;
        Some((update_map, doc))
    } else {
        None
    };
    drop(lock);
    drop(model);
    Ok((
        describe_model_routing(Some(&next_val), &providers, &runtimes),
        change,
    ))
}

pub(crate) async fn handle_preview(ctx: &ServerContext) -> Result<Value, RpcError> {
    let providers = peer_runtime::model_config::crud::list_providers(&ctx.config.data_home)
        .map_err(|_| RpcError::internal_error("MODEL_CONFIG_UNAVAILABLE"))?;
    let runtimes = read_routing_runtime_directory(ctx);
    let home = ctx.config.data_home.clone();
    let (settings, spent_by_role) = tokio::task::spawn_blocking(move || {
        let settings = read_settings(&home)?;
        let spend = read_today_role_spend(&home);
        Ok::<_, RpcError>((settings, spend))
    })
    .await
    .map_err(|_| RpcError::internal_error("model_routing.preview task failed"))??;

    let mut described = describe_model_routing(settings.get("modelRouting"), &providers, &runtimes);
    let described_providers = described["providers"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let described_runtimes = described["runtimes"]
        .as_array()
        .cloned()
        .unwrap_or_default();

    let mut worker_model: Option<WorkerInfo> = None;
    let mut resolutions = Vec::with_capacity(MODEL_ROLES.len());
    for &role in MODEL_ROLES {
        let spent = spent_by_role.get(role).copied().unwrap_or(0.0);
        let res = resolve_role_route(
            role,
            &providers,
            &runtimes,
            settings.get("modelRouting"),
            Some(spent),
            worker_model.as_ref(),
        );
        if role == "session_worker" && res.ok {
            worker_model = Some(WorkerInfo {
                runtime_id: res.runtime_id.clone(),
                family: res.family.clone(),
                provider_id: res.provider_id.clone(),
                model_provider_id: res.model_provider_id.clone(),
            });
        }
        let chosen_id = if res.ok {
            res.model_provider_id.clone()
        } else {
            String::new()
        };
        let chosen_prov = described_providers
            .iter()
            .find(|p| p.get("id").and_then(Value::as_str) == Some(chosen_id.as_str()));
        let rt = if res.ok {
            described_runtimes.iter().find(|r| {
                r.get("instanceId").and_then(Value::as_str) == Some(res.runtime_id.as_str())
            })
        } else {
            None
        };
        let model_id = if rt.and_then(|r| r.get("kind")).and_then(Value::as_str) == Some("peer") {
            chosen_id.clone()
        } else {
            res.model_id.clone()
        };
        let rt_model = rt
            .and_then(|r| r.get("models").and_then(Value::as_array))
            .and_then(|ms| {
                ms.iter()
                    .find(|m| m.get("id").and_then(Value::as_str) == Some(model_id.as_str()))
            });
        let label = rt_model
            .and_then(|m| m.get("label").and_then(Value::as_str))
            .or_else(|| chosen_prov.and_then(|p| p.get("label").and_then(Value::as_str)))
            .unwrap_or(&chosen_id)
            .to_owned();

        let mut row = Map::new();
        row.insert("role".into(), json!(role));
        if let Some(r) = rt {
            row.insert("runtimeId".into(), r["instanceId"].clone());
            row.insert("runtimeName".into(), r["displayName"].clone());
            row.insert("runtimeKind".into(), r["kind"].clone());
            row.insert("manifestId".into(), r["manifestId"].clone());
            row.insert("modelId".into(), json!(model_id));
        }
        if let Some(cs) = res.cross_source {
            row.insert("crossSource".into(), json!(cs));
        }
        if res.peer_core_fallback {
            row.insert("peerCoreFallback".into(), json!(true));
        }
        row.insert("ok".into(), json!(res.ok));
        row.insert(
            "modelProviderId".into(),
            if chosen_id.is_empty() {
                Value::Null
            } else {
                Value::String(chosen_id)
            },
        );
        row.insert(
            "reasoningEffort".into(),
            if res.ok {
                res.reasoning_effort
                    .map(Value::String)
                    .unwrap_or(Value::Null)
            } else {
                Value::Null
            },
        );
        row.insert(
            "fastMode".into(),
            if res.ok {
                json!(res.fast_mode)
            } else {
                Value::Null
            },
        );
        row.insert("label".into(), Value::String(label));
        row.insert(
            "source".into(),
            if res.ok {
                res.source.map(Value::String).unwrap_or(Value::Null)
            } else {
                Value::Null
            },
        );
        row.insert(
            "missing".into(),
            if res.ok {
                Value::Null
            } else {
                res.missing.map(Value::String).unwrap_or(Value::Null)
            },
        );
        row.insert(
            "reason".into(),
            if res.ok {
                Value::Null
            } else {
                res.reason.map(Value::String).unwrap_or(Value::Null)
            },
        );
        row.insert("spendExceeded".into(), json!(res.spend_exceeded));
        row.insert(
            "sameFamilyAsWorker".into(),
            res.same_family_as_worker
                .map(Value::Bool)
                .unwrap_or(Value::Null),
        );
        resolutions.push(Value::Object(row));
    }
    described["resolutions"] = Value::Array(resolutions);
    Ok(described)
}

// ---------------------------------------------------------------------------
// Project-Bot model views & profile policy validation (ADR 165 Wave 2B)
// Replaces apps/desktop/electron/main/project-agent/model-controls.mjs &
// profile-policy.mjs provider checks.
// ---------------------------------------------------------------------------

const PROJECT_BOT_VIEW_ROLES: [&str; 8] = [
    "project_agent",
    "session_worker",
    "verifier",
    "explorer",
    "visual_verifier",
    "memory_curator",
    "objective_probe",
    "compactor",
];

fn in_project_scope(model: &CatalogModel, project_policy: Option<&Value>) -> bool {
    let Some(scope) = project_policy
        .and_then(|p| p.get("scope"))
        .and_then(Value::as_object)
    else {
        return true;
    };
    if scope.get("localOnly") == Some(&Value::Bool(true)) && !model.local {
        return false;
    }
    if let Some(ids) = scope.get("modelProviderIds").and_then(Value::as_array)
        && !ids.is_empty()
        && !ids
            .iter()
            .filter_map(Value::as_str)
            .any(|id| id == model.model_provider_id)
    {
        return false;
    }
    if let Some(families) = scope.get("families").and_then(Value::as_array)
        && !families.is_empty()
        && !families
            .iter()
            .filter_map(Value::as_str)
            .any(|fam| fam.eq_ignore_ascii_case(&model.family))
    {
        return false;
    }
    true
}

fn missing_text_for_project(
    role: &str,
    reason: &str,
    project_policy: Option<&Value>,
    providers: &[Value],
) -> String {
    if role == "visual_verifier" && reason != "auto_pool" {
        let local_only = project_policy
            .and_then(|p| p.get("scope"))
            .and_then(|s| s.get("localOnly"))
            == Some(&Value::Bool(true));
        if reason == "scope" && !local_only {
            return "本项目的模型范围里没有能看图的模型".to_owned();
        }
        let has_vision = providers.iter().any(|p| {
            p.get("supportsVision") == Some(&Value::Bool(true))
                && (!local_only || p.get("local") == Some(&Value::Bool(true)))
        });
        if !has_vision {
            return if local_only {
                "本项目只允许本地模型，但没有能看图的本地模型".to_owned()
            } else {
                "没有能看图的模型".to_owned()
            };
        }
    }
    missing_text(role, reason)
}

fn resolve_project_role_route(
    role: &str,
    providers: &[Value],
    stored_routing: Option<&Value>,
    project_policy: Option<&Value>,
    worker_model: Option<&WorkerInfo>,
) -> Value {
    let routing = resolve_stored_model_routing(stored_routing, providers);
    let catalog = build_catalog(providers, &[]);
    let needs = role_needs(role);

    let mut layers: Vec<(&str, &Value)> = Vec::new();
    if let Some(override_setting) = project_policy
        .and_then(|p| p.get("overrides"))
        .and_then(|o| o.get(role))
        .filter(|v| v.is_object())
    {
        layers.push(("project", override_setting));
    }
    if let Some(global_setting) = routing
        .get("roles")
        .and_then(|r| r.get(role))
        .filter(|v| v.is_object())
    {
        layers.push(("global", global_setting));
    }

    let prefer_different = role == "verifier"
        && routing.get("verifierPreferDifferentFamily") == Some(&Value::Bool(true));

    for (layer_source, setting) in layers {
        let mode = setting.get("mode").and_then(Value::as_str).unwrap_or("");
        let tier_binding = if mode == "tier" {
            setting
                .get("tier")
                .and_then(Value::as_str)
                .and_then(|t| routing.get("tiers").and_then(|m| m.get(t)))
        } else {
            None
        };
        let ids: Vec<String> = match mode {
            "fixed" => {
                let id = text(setting.get("modelProviderId"));
                if id.is_empty() { Vec::new() } else { vec![id] }
            }
            "auto" => setting
                .get("pool")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .map(|v| text(Some(v)))
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default(),
            "tier" => {
                if let Some(b) = tier_binding {
                    let mut v = Vec::new();
                    let p = text(b.get("primary"));
                    if !p.is_empty() {
                        v.push(p);
                    }
                    if let Some(fbs) = b.get("fallbacks").and_then(Value::as_array) {
                        for fb in fbs {
                            let s = text(Some(fb));
                            if !s.is_empty() {
                                v.push(s);
                            }
                        }
                    }
                    v
                } else {
                    Vec::new()
                }
            }
            _ => Vec::new(),
        };
        if ids.is_empty() {
            continue;
        }
        let mut eligible: Vec<&CatalogModel> = Vec::new();
        let mut scope_reject = false;
        let mut cap_reject = false;
        for id in &ids {
            if let Some(model) = catalog
                .iter()
                .find(|m| m.runtime_id == PEER_ROUTING_RUNTIME && m.model_provider_id == *id)
            {
                if !in_project_scope(model, project_policy) {
                    scope_reject = true;
                    continue;
                }
                if !meets_capability(model, needs) {
                    cap_reject = true;
                    continue;
                }
                eligible.push(model);
            }
        }
        if eligible.is_empty() {
            let reason = if scope_reject && !cap_reject {
                "scope"
            } else if cap_reject {
                "capability"
            } else {
                "empty"
            };
            return json!({
                "ok": false,
                "reason": reason,
                "missing": missing_text_for_project(role, reason, project_policy, providers),
            });
        }
        if prefer_different {
            eligible.sort_by_key(|m| {
                if cross_source(m, worker_model) == Some("same") {
                    1
                } else {
                    0
                }
            });
        }
        let chosen = eligible[0];
        let tier_eff = tier_binding.and_then(|b| {
            b.get("primaryTarget")
                .and_then(|pt| pt.get("reasoningEffort"))
                .or_else(|| b.get("reasoningEffort"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
        let req_eff = match setting.get("reasoningEffort") {
            Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            _ => tier_eff,
        };
        let fast_mode = setting
            .get("fastMode")
            .and_then(Value::as_bool)
            .or_else(|| {
                tier_binding.and_then(|b| {
                    b.get("primaryTarget")
                        .and_then(|pt| pt.get("fastMode"))
                        .or_else(|| b.get("fastMode"))
                        .and_then(Value::as_bool)
                })
            })
            .unwrap_or(false);
        if let Some(ref eff) = req_eff
            && !chosen.reasoning_effort_levels.iter().any(|l| l == eff)
        {
            return json!({
                "ok": false,
                "reason": "reasoning",
                "missing": missing_text_for_project(role, "reasoning", project_policy, providers),
            });
        }
        if fast_mode && !chosen.supports_fast_mode {
            return json!({
                "ok": false,
                "reason": "fast_mode",
                "missing": missing_text_for_project(role, "fast_mode", project_policy, providers),
            });
        }
        let mut selection = json!({
            "providerId": chosen.provider_id,
            "runtimeId": chosen.runtime_id,
            "modelId": chosen.model_id,
            "modelProviderId": chosen.model_provider_id,
            "family": chosen.family,
            "fastMode": fast_mode,
        });
        if let Some(eff) = req_eff.or_else(|| chosen.reasoning_effort.clone()) {
            selection["reasoningEffort"] = Value::String(eff);
        }
        let source = if mode == "auto" { "auto" } else { layer_source };
        let mut res = json!({
            "ok": true,
            "selection": selection,
            "source": source,
        });
        if role == "verifier" {
            res["sameFamilyAsWorker"] = json!(same_family(chosen, worker_model));
        }
        return res;
    }

    json!({
        "ok": false,
        "reason": "empty",
        "missing": missing_text_for_project(role, "empty", project_policy, providers),
    })
}

/// Computes `modelOptions` and `modelViews` for `project.bot.get` in exact parity
/// with `apps/desktop/electron/main/project-agent/model-controls.mjs`.
pub(crate) fn project_bot_model_controls(
    ctx: &ServerContext,
    project_policy: Option<&Value>,
) -> (Vec<Value>, Value) {
    let raw_providers =
        peer_runtime::model_config::crud::list_providers(&ctx.config.data_home).unwrap_or_default();
    let providers: Vec<Value> = raw_providers
        .into_iter()
        .filter(|m| m.get("enabled") != Some(&Value::Bool(false)))
        .collect();
    let model_options: Vec<Value> = providers
        .iter()
        .filter_map(project_routing_menu_option)
        .collect();
    let settings = read_settings(&ctx.config.data_home).unwrap_or_else(|_| json!({}));
    let stored_routing = settings.get("modelRouting");

    let worker_res = resolve_project_role_route(
        "session_worker",
        &providers,
        stored_routing,
        project_policy,
        None,
    );
    let worker_info = if worker_res["ok"] == true {
        let mp = worker_res["selection"]["modelProviderId"]
            .as_str()
            .unwrap_or("")
            .to_owned();
        let prov = providers
            .iter()
            .find(|p| p.get("id").and_then(Value::as_str) == Some(mp.as_str()));
        prov.map(|p| WorkerInfo {
            runtime_id: PEER_ROUTING_RUNTIME.to_owned(),
            family: provider_family(p),
            provider_id: {
                let g = text(p.get("groupId"));
                if g.is_empty() { mp.clone() } else { g }
            },
            model_provider_id: mp,
        })
    } else {
        None
    };

    let mut views = Map::new();
    for role in PROJECT_BOT_VIEW_ROLES {
        let resolution = resolve_project_role_route(
            role,
            &providers,
            stored_routing,
            project_policy,
            worker_info.as_ref(),
        );
        let mut eligible_ids = Vec::new();
        for p in &providers {
            let pid = text(p.get("id"));
            if pid.is_empty() {
                continue;
            }
            let mut trial_policy = project_policy
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let mut trial_overrides = trial_policy
                .get("overrides")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            trial_overrides.insert(
                role.to_owned(),
                json!({ "mode": "fixed", "modelProviderId": pid }),
            );
            trial_policy.insert("overrides".to_owned(), Value::Object(trial_overrides));
            let trial = resolve_project_role_route(
                role,
                &providers,
                stored_routing,
                Some(&Value::Object(trial_policy)),
                worker_info.as_ref(),
            );
            if trial["ok"] == true {
                eligible_ids.push(Value::String(pid));
            }
        }
        views.insert(
            role.to_owned(),
            json!({
                "resolution": resolution,
                "eligibleModelIds": eligible_ids,
            }),
        );
    }
    (model_options, Value::Object(views))
}

/// Validates a project `modelPolicy` patch against currently configured providers
/// (matching `apps/desktop/electron/main/project-agent/profile-policy.mjs`).
/// Unchanged slots retain tolerance for stale model IDs so users can edit other fields.
pub(crate) fn validate_profile_model_policy_against_providers(
    data_home: &Path,
    policy: &Value,
    current_policy: Option<&Value>,
) -> Result<(), &'static str> {
    if policy.is_null() {
        return Ok(());
    }
    let Some(obj) = policy.as_object() else {
        return Err("INVALID_MODEL_POLICY");
    };
    let raw_providers = peer_runtime::model_config::crud::list_providers(data_home)
        .map_err(|_| "MODEL_CONFIG_UNAVAILABLE")?;
    let enabled_providers: Vec<&Value> = raw_providers
        .iter()
        .filter(|m| m.get("enabled") != Some(&Value::Bool(false)))
        .collect();
    let allowed_ids: HashSet<String> = enabled_providers
        .iter()
        .filter_map(|m| m.get("id").and_then(Value::as_str).map(str::to_owned))
        .collect();
    let same_json = |a: Option<&Value>, b: Option<&Value>| match (a, b) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    };

    if let Some(scope) = obj.get("scope").and_then(Value::as_object)
        && let Some(ids_val) = scope.get("modelProviderIds")
    {
        let Some(arr) = ids_val.as_array() else {
            return Err("INVALID_MODEL_POLICY");
        };
        let current_ids = current_policy
            .and_then(|p| p.get("scope"))
            .and_then(|s| s.get("modelProviderIds"));
        let unchanged = same_json(Some(ids_val), current_ids);
        if !unchanged
            && arr
                .iter()
                .any(|v| v.as_str().is_none_or(|id| !allowed_ids.contains(id)))
        {
            return Err("INVALID_MODEL_POLICY");
        }
    }

    if let Some(overrides) = obj.get("overrides").and_then(Value::as_object) {
        for (role, setting_val) in overrides {
            let Some(setting) = setting_val.as_object() else {
                return Err("INVALID_MODEL_POLICY");
            };
            let current_setting = current_policy
                .and_then(|p| p.get("overrides"))
                .and_then(|o| o.get(role));
            let unchanged = same_json(Some(setting_val), current_setting);
            let mode = setting.get("mode").and_then(Value::as_str).unwrap_or("");
            if !unchanged {
                match mode {
                    "fixed" => {
                        let pid = setting
                            .get("modelProviderId")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if !allowed_ids.contains(pid) {
                            return Err("INVALID_MODEL_POLICY");
                        }
                    }
                    "auto" => {
                        let valid_pool =
                            setting
                                .get("pool")
                                .and_then(Value::as_array)
                                .is_some_and(|arr| {
                                    !arr.is_empty()
                                        && arr.iter().all(|v| {
                                            v.as_str().is_some_and(|id| allowed_ids.contains(id))
                                        })
                                });
                        if !valid_pool {
                            return Err("INVALID_MODEL_POLICY");
                        }
                    }
                    _ => {}
                }
            }
            if !unchanged && mode == "fixed" {
                let pid = setting
                    .get("modelProviderId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let chosen = enabled_providers
                    .iter()
                    .copied()
                    .find(|m| m.get("id").and_then(Value::as_str) == Some(pid));
                if let Some(eff) = setting
                    .get("reasoningEffort")
                    .filter(|v| !v.is_null())
                    .and_then(Value::as_str)
                    && let Some(model) = chosen
                {
                    let levels = model_reasoning_levels(model);
                    if !levels.iter().any(|l| l == eff) {
                        return Err("INVALID_REASONING_EFFORT");
                    }
                }
                if setting.get("fastMode") == Some(&Value::Bool(true))
                    && let Some(model) = chosen
                    && !model_supports_fast_mode(model)
                {
                    return Err("INVALID_FAST_MODE");
                }
            }
        }
    }
    Ok(())
}

//! Strongly typed dynamic runtime/model/effort catalog, permission access policy,
//! Git worktree baseline, and ADR 115 input-prediction RPC payloads matching
//! `crates/peer-core-rpc/src/` (`runtime_rpc.rs`, `fs_rpc/git.rs`, `project_bot.rs`,
//! `input_prediction_rpc.rs`).
//!
//! Zero model IDs or reasoning effort levels are hardcoded here — all selectable
//! options are hydrated dynamically from Peer Core probes and catalogs.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

use crate::rpc::RuntimeBinding;

/// Returns `true` when `raw` matches a standard hyphenated UUID (8-4-4-4-12 hex digits),
/// which is an internal config/catalog key and must NEVER be displayed to end users as a model name.
pub fn looks_like_uuid(raw: &str) -> bool {
    let s = raw.trim();
    if s.len() != 36 {
        return false;
    }
    let bytes = s.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if matches!(idx, 8 | 13 | 18 | 23) {
            if b != b'-' {
                return false;
            }
        } else if !b.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

/// Canonical natural bucket for a reasoning effort wire token.
/// Ensures `自动 -> 关闭 -> 低 -> 中 -> 高 -> 极高` ordering with zero duplicate UI labels.
fn effort_canonical_bucket(raw: &str) -> Option<(u8, &'static str)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" => None,
        "auto" | "default" => Some((0, "auto")),
        "off" | "none" | "minimal" => Some((1, "off")),
        "low" => Some((2, "low")),
        "medium" | "med" => Some((3, "medium")),
        "high" => Some((4, "high")),
        "xhigh" | "max" | "very_high" => Some((5, "xhigh")),
        _ => None,
    }
}

/// Deduplicates and canonically orders reasoning effort options in natural ascending order
/// (`自动` -> `关闭` -> `低` -> `中` -> `高` -> `极高`) while preserving one valid wire token
/// per semantic bucket so the UI NEVER renders duplicate labels like `关闭 | 关闭` or `极高 | 极高`.
pub fn normalize_and_dedup_efforts(raw_efforts: &[String]) -> Vec<String> {
    let mut bucket_best: [Option<String>; 6] = [None, None, None, None, None, None];
    let mut custom: Vec<String> = Vec::new();
    let mut seen_custom: HashSet<String> = HashSet::new();

    for raw in raw_efforts {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if let Some((rank, _)) = effort_canonical_bucket(&lower) {
            let slot = &mut bucket_best[rank as usize];
            match slot {
                None => *slot = Some(trimmed.to_owned()),
                Some(existing) => {
                    // Prefer the cleaner wire token when both aliases exist (e.g. "default" over "auto",
                    // "off" over "minimal", "xhigh" over "max").
                    let existing_lower = existing.to_ascii_lowercase();
                    let prefer_new =
                        (rank == 0 && lower == "default" && existing_lower != "default")
                            || (rank == 1 && lower == "off" && existing_lower == "minimal")
                            || (rank == 5 && lower == "xhigh" && existing_lower == "max");
                    if prefer_new {
                        *slot = Some(trimmed.to_owned());
                    }
                }
            }
        } else if seen_custom.insert(lower) {
            custom.push(trimmed.to_owned());
        }
    }

    let mut out: Vec<String> = bucket_best.into_iter().flatten().collect();
    out.extend(custom);
    out
}

/// Single dynamically discovered model option returned by Peer Core.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeModelOption {
    #[serde(default)]
    pub supports_fast_mode: bool,
    /// Canonical wire identifier sent in `RuntimeBinding.model`
    /// (for Peer Core: `<providerId>::<modelId>`, which `resolve_harness_model` /
    /// `resolve_catalog` resolves unambiguously even when two channels share a model slug).
    pub id: String,
    /// Optional legacy config entry UUID (`entryId`) so pre-existing v0.1.0 bindings
    /// that stored a raw UUID still match this option without ever displaying a UUID.
    #[serde(default)]
    pub entry_id: Option<String>,
    /// Human-readable display label (NEVER a raw UUID!).
    pub label: String,
    #[serde(default)]
    pub provider_label: Option<String>,
    /// Underlying model slug (e.g. `deepseek-chat`, `glm-5`, `gpt-5.4`) for brand/icon matching.
    #[serde(default)]
    pub model_slug: Option<String>,
    /// Supported reasoning effort tiers advertised dynamically by Core for this model (deduped & ordered).
    #[serde(default)]
    pub supported_efforts: Vec<String>,
    #[serde(default)]
    pub default_effort: Option<String>,
    #[serde(default)]
    pub is_default: bool,
}

impl RuntimeModelOption {
    /// Matches a stored `RuntimeBinding.model` key whether it is canonical
    /// (`<providerId>::<modelId>`), a legacy v0.1.0 UUID (`entry_id`), or a bare model slug.
    pub fn matches_key(&self, key: &str) -> bool {
        let trimmed = key.trim();
        !trimmed.is_empty()
            && (self.id == trimmed
                || self.entry_id.as_deref() == Some(trimmed)
                || self.model_slug.as_deref() == Some(trimmed))
    }
}

/// Single dynamically discovered execution engine entry (`Peer Core`, local Codex,
/// Claude Code, OpenCode, Gemini CLI, or ACP instances).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeEngineOption {
    #[serde(default)]
    pub diagnostic: Option<String>,
    pub id: String,
    pub kind: String,
    pub display_name: String,
    #[serde(default)]
    pub instance_id: Option<String>,
    #[serde(default)]
    pub acp_product_id: Option<String>,
    #[serde(default)]
    pub admitted: bool,
    #[serde(default)]
    pub models: Vec<RuntimeModelOption>,
    /// Engine-level supported reasoning effort tiers (dynamically populated from Core).
    #[serde(default)]
    pub supported_efforts: Vec<String>,
}

impl RuntimeEngineOption {
    pub fn brand_key(&self) -> &str {
        if self.kind.eq_ignore_ascii_case("acp") {
            self.acp_product_id.as_deref().unwrap_or("custom_acp")
        } else {
            self.kind.as_str()
        }
    }

    pub fn efforts_for_model(&self, model_id: Option<&str>) -> Vec<String> {
        if let Some(mid) = model_id
            && let Some(m) = self.models.iter().find(|m| m.matches_key(mid))
        {
            if !m.supported_efforts.is_empty() {
                return normalize_and_dedup_efforts(&m.supported_efforts);
            }
            // If this specific model explicitly has no reasoning efforts, do not inherit unrelated
            // efforts from other models on Peer Core.
            if self.kind.eq_ignore_ascii_case("peer") {
                return Vec::new();
            }
        }
        if let Some(first_default) = self
            .models
            .iter()
            .find(|m| m.is_default && !m.supported_efforts.is_empty())
            .or_else(|| self.models.first())
            && !first_default.supported_efforts.is_empty()
        {
            return normalize_and_dedup_efforts(&first_default.supported_efforts);
        }
        normalize_and_dedup_efforts(&self.supported_efforts)
    }

    /// Resolves a human-readable model label for a binding's `model` key (never returning a raw UUID).
    pub fn display_model_label(&self, model_id: Option<&str>) -> Option<String> {
        if let Some(mid) = model_id.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(found) = self.models.iter().find(|m| m.matches_key(mid)) {
                return Some(found.label.clone());
            }
            if !looks_like_uuid(mid) {
                return Some(
                    mid.split_once("::")
                        .map(|(_, slug)| slug.trim())
                        .filter(|s| !s.is_empty())
                        .unwrap_or(mid)
                        .to_owned(),
                );
            }
        }
        self.models
            .iter()
            .find(|m| m.is_default)
            .or_else(|| self.models.first())
            .map(|m| m.label.clone())
    }
}

/// Dynamic runtime catalog hydrated from `runtime.list`, `runtime.instances.list`,
/// and `runtime.probe`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RuntimeCatalogState {
    pub engines: Vec<RuntimeEngineOption>,
    pub loaded: bool,
}

impl RuntimeCatalogState {
    pub fn engine_for_binding(
        &self,
        binding: Option<&RuntimeBinding>,
    ) -> Option<&RuntimeEngineOption> {
        let Some(b) = binding else {
            return self
                .engines
                .iter()
                .find(|e| e.kind.eq_ignore_ascii_case("peer"))
                .or_else(|| self.engines.first());
        };
        if let Some(inst) = b.instance_id.as_deref()
            && let Some(found) = self
                .engines
                .iter()
                .find(|e| e.instance_id.as_deref() == Some(inst) || e.id == inst)
        {
            return Some(found);
        }
        if b.kind.eq_ignore_ascii_case("acp")
            && let Some(prod) = b.acp_product_id.as_deref()
            && let Some(found) = self
                .engines
                .iter()
                .find(|e| e.acp_product_id.as_deref() == Some(prod))
        {
            return Some(found);
        }
        self.engines
            .iter()
            .find(|e| e.kind.eq_ignore_ascii_case(&b.kind))
            .or_else(|| self.engines.first())
    }
}

/// Workspace execution permission level controlled by the composer permission pill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceAccessLevel {
    FullAccess,
    #[default]
    AskBeforeLocal,
    SessionOnly,
    ReadOnly,
}

impl WorkspaceAccessLevel {
    pub fn from_api_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "full_local" | "full_access" | "full" | "allow_all" => Self::FullAccess,
            "restricted_local" | "read_only" | "readonly" | "deny_write" => Self::ReadOnly,
            "session_only" | "session_local" => Self::SessionOnly,
            _ => Self::AskBeforeLocal,
        }
    }

    pub const fn as_api_str(self) -> &'static str {
        match self {
            Self::FullAccess => "full_local",
            Self::AskBeforeLocal => "ask_before_local",
            Self::SessionOnly => "session_local",
            Self::ReadOnly => "restricted_local",
        }
    }
}

/// Single Git repository entry inside `project.git.overview`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitRepoSummary {
    pub repo_key: String,
    pub name: String,
    #[serde(default)]
    pub head_ref: Option<String>,
    #[serde(default)]
    pub default_base: Option<String>,
    #[serde(default)]
    pub dirty: bool,
}

/// Managed worktree summary surfaced in the Composer worktree baseline popover.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedWorktreeItem {
    pub id: String,
    pub branch: String,
    pub repo_name: String,
    #[serde(default)]
    pub task_title: Option<String>,
    #[serde(default)]
    pub active: bool,
}

/// Aggregated Git baseline & managed worktrees view for one Bot workspace.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GitOverviewState {
    pub mode: String,
    pub repos: Vec<GitRepoSummary>,
    pub default_bases: HashMap<String, String>,
    pub candidate_branches: Vec<String>,
    pub managed_worktrees: Vec<ManagedWorktreeItem>,
}

impl GitOverviewState {
    pub fn active_base_ref(&self) -> String {
        if let Some(repo) = self.repos.first() {
            if let Some(base) = self.default_bases.get(&repo.repo_key)
                && !base.trim().is_empty()
            {
                return short_branch_name(base);
            }
            if let Some(base) = repo.default_base.as_deref()
                && !base.trim().is_empty()
            {
                return short_branch_name(base);
            }
            if let Some(head) = repo.head_ref.as_deref()
                && !head.trim().is_empty()
            {
                return short_branch_name(head);
            }
        }
        String::new()
    }
}

/// Strips `refs/heads/` or `refs/remotes/origin/` prefixes for compact pill display.
pub fn short_branch_name(raw: &str) -> String {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix("refs/heads/")
        .or_else(|| trimmed.strip_prefix("refs/remotes/origin/"))
        .or_else(|| trimmed.strip_prefix("origin/"))
        .unwrap_or(trimmed)
        .to_owned()
}

/// Request payload for `project.conversation.setRuntime`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetConversationRuntimeRequest {
    pub workspace_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    pub runtime_binding: RuntimeBinding,
}

/// Request payload for `input_prediction.request` (ADR 115).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InputPredictionRequest {
    pub request_id: String,
    pub workspace_id: String,
    pub conversation_id: String,
    pub composer_instance_id: String,
    pub surface: String,
    pub mode: String,
    pub draft_version: i64,
    pub draft_text: String,
    pub selection_start: usize,
    pub selection_end: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quote_message_id: Option<String>,
}

/// Decoded ghost prediction suggestion from `input_prediction.request`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InputPredictionCandidate {
    pub request_id: String,
    pub kind: String,
    pub text: String,
    pub draft_version: i64,
}
pub(crate) fn probe_current(instances: Option<&Value>, probes: &Value) -> bool {
    probes
        .get("revision")
        .and_then(Value::as_u64)
        .is_none_or(|r| Some(r) == instances.and_then(|v| v["revision"].as_u64()))
}

pub(super) fn probe_matches(p: &Value, id: &str, kind: &str, manifest: Option<&str>) -> bool {
    let k = p["kind"].as_str().or_else(|| p["runtimeKind"].as_str());
    let product = p["manifestId"]
        .as_str()
        .or_else(|| p["acpProductId"].as_str());
    if k.is_some_and(|k| k != kind) || product.zip(manifest).is_some_and(|(a, b)| a != b) {
        return false;
    }
    if let Some(i) = p["instanceId"].as_str() {
        return i == id;
    }
    product.map_or(k == Some(kind) && kind != "acp", |m| Some(m) == manifest)
}

/// RuntimeInstanceConfig carries a manifest reference. Match FrozenRuntimeInstance::kind.
pub(super) fn instance_kind<'a>(item: &'a Value, manifests: Option<&Value>) -> Option<&'a str> {
    if let Some(kind) = item
        .get("kind")
        .or_else(|| item.get("runtimeKind"))
        .and_then(Value::as_str)
    {
        return Some(kind);
    }
    let id = item["manifestId"].as_str()?;
    let transport = manifests
        .and_then(|root| root.as_array().or_else(|| root["manifests"].as_array()))
        .and_then(|rows| rows.iter().find(|row| row["id"] == id))
        .and_then(|row| row["transport"].as_str());
    match transport {
        Some("peer_native") => Some("peer"),
        Some("codex_app_server") => Some("codex"),
        Some("claude_stream_json") => Some("claude_code"),
        Some("acp_stdio") => Some("acp"),
        _ if item["instanceId"] == "peer-builtin" => Some("peer"),
        _ => {
            tracing::warn!(
                method = "runtime.instances.list",
                path = "instances[].manifestId",
                "unresolved runtime manifest"
            );
            None
        }
    }
}

/// Decodes `runtime.list` + `runtime.instances.list` + per-kind `runtime.probe`
/// responses into a purely dynamic [`RuntimeCatalogState`] (zero hardcoded models/efforts).
pub fn decode_runtime_catalog(
    list_val: Option<&Value>,
    instances_val: Option<&Value>,
    probes: &[Value],
) -> RuntimeCatalogState {
    decode_runtime_catalog_with_llm(list_val, instances_val, None, probes, None, None)
}

/// Full real-Core dynamic runtime catalog decoder combining:
/// - `runtime.list` + `runtime.instances.list` + `runtime.manifests.list`
/// - `runtime.instances.probe({ all: true })` / `runtime.probe`
/// - `classic.llm.catalog` + `classic.llm.providers.groups` (human-readable Peer Core models
///   with zero raw UUID display names and per-model deduplicated reasoning efforts).
pub fn decode_runtime_catalog_with_llm(
    list_val: Option<&Value>,
    instances_val: Option<&Value>,
    manifests_val: Option<&Value>,
    probes: &[Value],
    llm_catalog_val: Option<&Value>,
    llm_providers_val: Option<&Value>,
) -> RuntimeCatalogState {
    let mut engines: Vec<RuntimeEngineOption> = Vec::new();
    let mut manifest_names: HashMap<String, String> = HashMap::new();

    if let Some(man_root) = manifests_val {
        let arr = man_root
            .as_array()
            .or_else(|| man_root.get("manifests").and_then(Value::as_array))
            .or_else(|| man_root.get("items").and_then(Value::as_array));
        if let Some(items) = arr {
            for item in items {
                if let Some(id) = item
                    .get("id")
                    .or_else(|| item.get("manifestId"))
                    .and_then(Value::as_str)
                {
                    let name = item
                        .get("displayName")
                        .or_else(|| item.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or(id);
                    manifest_names.insert(id.to_owned(), name.to_owned());
                }
            }
        }
    }

    if let Some(inst_root) = instances_val {
        let mut all_entries: Vec<&Value> = Vec::new();
        for key in ["instances", "discoveredInstances"] {
            if let Some(arr) = inst_root.get(key).and_then(Value::as_array) {
                all_entries.extend(arr.iter());
            }
        }
        for item in all_entries {
            let Some(kind) = crate::rpc::runtime::instance_kind(item, manifests_val) else {
                continue;
            };
            let raw_instance_id = item
                .get("instanceId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            // Keep protocol-valid instanceId (no ':' synthetic prefix); fall back to None for builtin.
            let instance_id = raw_instance_id
                .filter(|s| !s.contains(':'))
                .map(str::to_owned);
            let acp_product_id = item
                .get("acpProductId")
                .or_else(|| item.get("manifestId"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let id = raw_instance_id
                .map(str::to_owned)
                .or_else(|| acp_product_id.clone())
                .unwrap_or_else(|| kind.to_owned());
            if engines.iter().any(|e| {
                e.id == id
                    || (instance_id.is_some() && e.instance_id == instance_id)
                    || (kind.eq_ignore_ascii_case("peer") && e.kind.eq_ignore_ascii_case("peer"))
            }) {
                continue;
            }
            let display_name = item
                .get("displayName")
                .or_else(|| item.get("name"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    acp_product_id
                        .as_deref()
                        .and_then(|mid| manifest_names.get(mid).cloned())
                })
                .unwrap_or_else(|| {
                    crate::ui::icons::runtime_brand_label(acp_product_id.as_deref().unwrap_or(kind))
                });
            let admitted = item
                .get("enabled")
                .or_else(|| item.get("admitted"))
                .and_then(Value::as_bool)
                .unwrap_or(true);
            engines.push(RuntimeEngineOption {
                diagnostic: None,
                id,
                kind: kind.to_owned(),
                display_name,
                instance_id,
                acp_product_id,
                admitted,
                models: Vec::new(),
                supported_efforts: Vec::new(),
            });
        }
    }

    if let Some(list_root) = list_val
        && let Some(arr) = list_root.get("instances").and_then(Value::as_array)
    {
        for item in arr {
            let Some(kind) = item.get("kind").and_then(Value::as_str) else {
                continue;
            };
            let raw_instance_id = item
                .get("instanceId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let instance_id = raw_instance_id
                .filter(|s| !s.contains(':'))
                .map(str::to_owned);
            let id = raw_instance_id
                .map(str::to_owned)
                .unwrap_or_else(|| kind.to_owned());
            if engines
                .iter()
                .any(|e| e.id == id || e.kind.eq_ignore_ascii_case(kind))
            {
                continue;
            }
            engines.push(RuntimeEngineOption {
                diagnostic: None,
                id,
                kind: kind.to_owned(),
                display_name: crate::ui::icons::runtime_brand_label(kind),
                instance_id,
                acp_product_id: None,
                admitted: true,
                models: Vec::new(),
                supported_efforts: Vec::new(),
            });
        }
    }

    // Build lookup map of Peer Core models from `classic.llm.catalog` + `classic.llm.providers.groups`
    // so Peer Core NEVER displays raw config UUIDs as model labels!
    type ProviderModelMeta = (String, String, bool, Vec<String>, Option<String>);
    let mut provider_meta_by_id: HashMap<String, ProviderModelMeta> = HashMap::new();
    if let Some(prov_root) = llm_providers_val {
        let arr = prov_root
            .as_array()
            .or_else(|| prov_root.get("items").and_then(Value::as_array))
            .or_else(|| prov_root.get("providers").and_then(Value::as_array));
        if let Some(items) = arr {
            for item in items {
                let Some(id) = item.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let model_slug = item
                    .get("model")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if model_slug.is_empty() {
                    continue;
                }
                let model_label = item
                    .get("modelLabel")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !looks_like_uuid(s))
                    .unwrap_or(model_slug)
                    .to_owned();
                let provider_name = item
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("")
                    .to_owned();
                let is_default = item
                    .get("isDefault")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let efforts: Vec<String> = item
                    .get("reasoningEffortLevels")
                    .or_else(|| item.get("reasoningEffortValues"))
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                let default_effort = item
                    .get("reasoningDefaultEffort")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                provider_meta_by_id.insert(
                    id.to_owned(),
                    (
                        model_label,
                        provider_name,
                        is_default,
                        normalize_and_dedup_efforts(&efforts),
                        default_effort,
                    ),
                );
            }
        }
    }

    let mut peer_models_from_catalog: Vec<RuntimeModelOption> = Vec::new();
    if let Some(cat_root) = llm_catalog_val {
        let arr = cat_root
            .as_array()
            .or_else(|| cat_root.get("items").and_then(Value::as_array))
            .or_else(|| cat_root.get("models").and_then(Value::as_array));
        if let Some(items) = arr {
            for item in items {
                let Some(entry_id) = item
                    .get("entryId")
                    .or_else(|| item.get("id"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let provider_group_id = item
                    .get("providerId")
                    .or_else(|| item.get("groupId"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let model_slug = item
                    .get("modelId")
                    .or_else(|| item.get("model"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !looks_like_uuid(s))
                    .map(str::to_owned);
                let canonical_wire_id = match (provider_group_id, model_slug.as_deref()) {
                    (Some(pid), Some(slug)) => format!("{pid}::{slug}"),
                    _ => entry_id.to_owned(),
                };
                let provider_meta = provider_meta_by_id.get(entry_id);
                let raw_display = item
                    .get("displayName")
                    .or_else(|| item.get("modelLabel"))
                    .or_else(|| item.get("label"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !looks_like_uuid(s));
                // `classic.llm.catalog` formats `displayName` as `"{modelLabel} · {channelName}"`.
                // Split cleanly so `label` is the short model name and `provider_label` is the
                // channel subtitle without repeating the channel name twice in popover rows.
                let (split_model, split_provider) = raw_display
                    .and_then(|s| s.split_once(" · "))
                    .map(|(m, p)| (Some(m.trim()), Some(p.trim())))
                    .unwrap_or((raw_display, None));
                let provider_label = provider_meta
                    .map(|m| m.1.clone())
                    .filter(|s| !s.is_empty())
                    .or_else(|| split_provider.filter(|s| !s.is_empty()).map(str::to_owned))
                    .or_else(|| {
                        item.get("providerName")
                            .or_else(|| item.get("providerLabel"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                    });
                let base_label = provider_meta
                    .map(|m| m.0.clone())
                    .filter(|s| !s.is_empty() && !looks_like_uuid(s))
                    .or_else(|| {
                        split_model
                            .filter(|s| !s.is_empty() && !looks_like_uuid(s))
                            .map(str::to_owned)
                    })
                    .or_else(|| model_slug.clone())
                    .unwrap_or_else(|| "已配置模型".to_owned());
                let raw_efforts: Vec<String> = item
                    .get("supportedReasoningEfforts")
                    .or_else(|| item.get("reasoningEffortLevels"))
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .filter(|v: &Vec<String>| !v.is_empty())
                    .or_else(|| provider_meta.map(|m| m.3.clone()))
                    .unwrap_or_default();
                let supported_efforts = normalize_and_dedup_efforts(&raw_efforts);
                let default_effort = item
                    .get("defaultReasoningEffort")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| provider_meta.and_then(|m| m.4.clone()))
                    .or_else(|| supported_efforts.first().cloned());
                let is_default = item
                    .get("isDefault")
                    .and_then(Value::as_bool)
                    .unwrap_or_else(|| provider_meta.is_some_and(|m| m.2));
                peer_models_from_catalog.push(RuntimeModelOption {
                    supports_fast_mode: item["supportsFastMode"] == true,
                    id: canonical_wire_id,
                    entry_id: Some(entry_id.to_owned()),
                    label: base_label,
                    provider_label,
                    model_slug,
                    supported_efforts,
                    default_effort,
                    is_default,
                });
            }
        }
    }
    // If `classic.llm.catalog` was empty or unavailable, fall back cleanly to `classic.llm.providers.groups`.
    if peer_models_from_catalog.is_empty()
        && let Some(prov_root) = llm_providers_val
        && let Some(items) = prov_root
            .as_array()
            .or_else(|| prov_root.get("items").and_then(Value::as_array))
    {
        for item in items {
            let Some(entry_id) = item.get("id").and_then(Value::as_str) else {
                continue;
            };
            let Some(model_slug) = item
                .get("model")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && !looks_like_uuid(s))
            else {
                continue;
            };
            let label = item
                .get("modelLabel")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && !looks_like_uuid(s))
                .unwrap_or(model_slug)
                .to_owned();
            let provider_label = item
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let efforts: Vec<String> = item
                .get("reasoningEffortLevels")
                .or_else(|| item.get("reasoningEffortValues"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let supported_efforts = normalize_and_dedup_efforts(&efforts);
            let default_effort = item
                .get("reasoningDefaultEffort")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| supported_efforts.first().cloned());
            let group_id = item
                .get("groupId")
                .or_else(|| item.get("providerId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let canonical_wire_id = match group_id {
                Some(gid) => format!("{gid}::{model_slug}"),
                None => entry_id.to_owned(),
            };
            peer_models_from_catalog.push(RuntimeModelOption {
                supports_fast_mode: item["supportsFastMode"] == true,
                id: canonical_wire_id,
                entry_id: Some(entry_id.to_owned()),
                label,
                provider_label,
                model_slug: Some(model_slug.to_owned()),
                supported_efforts,
                default_effort,
                is_default: item
                    .get("isDefault")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            });
        }
    }

    // Disambiguate duplicate display labels across different provider channels
    // (e.g. `deepseek-chat · DeepSeek` vs `deepseek-chat · OpenRouter`).
    let mut label_counts: HashMap<String, usize> = HashMap::new();
    for m in &peer_models_from_catalog {
        *label_counts.entry(m.label.clone()).or_default() += 1;
    }
    for m in &mut peer_models_from_catalog {
        if label_counts.get(&m.label).copied().unwrap_or(0) > 1
            && let Some(prov) = m.provider_label.as_deref()
            && !prov.is_empty()
            && !m.label.contains(prov)
        {
            m.label = format!("{} · {}", m.label, prov);
        }
    }

    // Flatten probes: support both single probe objects (`runtime.probe`) and batched probe arrays
    // (`runtime.instances.probe({ all: true })` returning `{ probes: [...] }`).
    let mut flat_probes: Vec<&Value> = Vec::new();
    for p in probes {
        if !probe_current(instances_val, p) {
            continue;
        }
        if let Some(arr) = p.get("probes").and_then(Value::as_array) {
            flat_probes.extend(arr.iter());
        } else if let Some(arr) = p.as_array() {
            flat_probes.extend(arr.iter());
        } else if p.is_object() {
            flat_probes.push(p);
        }
    }

    // Merge capabilities (dynamic models & dynamic deduplicated reasoning efforts) from each probe result.
    for probe in flat_probes {
        let kind = probe
            .get("kind")
            .or_else(|| probe.get("runtimeKind"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let instance_id = probe.get("instanceId").and_then(Value::as_str);
        let caps = probe.get("capabilities");
        let raw_probe_efforts: Vec<String> = caps
            .and_then(|c| c.get("efforts"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let probe_efforts = normalize_and_dedup_efforts(&raw_probe_efforts);

        // Prefer structured `routingModels` when returned by `runtime.instances.probe`.
        let routing_models: Vec<RuntimeModelOption> = probe
            .get("routingModels")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| {
                        let id = m
                            .get("id")
                            .or_else(|| m.get("modelId"))
                            .and_then(Value::as_str)?
                            .to_owned();
                        let label = m
                            .get("label")
                            .or_else(|| m.get("displayName"))
                            .or_else(|| m.get("name"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty() && !looks_like_uuid(s))
                            .map(str::to_owned)
                            .or_else(|| provider_meta_by_id.get(&id).map(|meta| meta.0.clone()))
                            .unwrap_or_else(|| {
                                if looks_like_uuid(&id) {
                                    "已配置模型".to_owned()
                                } else {
                                    id.clone()
                                }
                            });
                        let raw_effs: Vec<String> = m
                            .get("supportedReasoningEfforts")
                            .or_else(|| m.get("reasoningEffortLevels"))
                            .or_else(|| m.get("efforts"))
                            .and_then(Value::as_array)
                            .map(|ea| {
                                ea.iter()
                                    .filter_map(Value::as_str)
                                    .map(str::to_owned)
                                    .collect()
                            })
                            .unwrap_or_default();
                        let supported_efforts = if raw_effs.is_empty() {
                            probe_efforts.clone()
                        } else {
                            normalize_and_dedup_efforts(&raw_effs)
                        };
                        Some(RuntimeModelOption {
                            supports_fast_mode: m["supportsFastMode"] == true,
                            model_slug: m
                                .get("modelId")
                                .and_then(Value::as_str)
                                .filter(|s| !looks_like_uuid(s))
                                .map(str::to_owned)
                                .or_else(|| (!looks_like_uuid(&id)).then(|| id.clone())),
                            entry_id: m.get("entryId").and_then(Value::as_str).map(str::to_owned),
                            id,
                            label,
                            provider_label: m
                                .get("providerLabel")
                                .or_else(|| m.get("providerName"))
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                            default_effort: m
                                .get("defaultReasoningEffort")
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                                .or_else(|| supported_efforts.first().cloned()),
                            supported_efforts,
                            is_default: m
                                .get("isDefault")
                                .and_then(Value::as_bool)
                                .unwrap_or(false),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        let probe_models: Vec<RuntimeModelOption> = if !routing_models.is_empty() {
            routing_models
        } else {
            caps.and_then(|c| c.get("models"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|m| {
                            if let Some(s) = m.as_str() {
                                if let Some((mlabel, pname, is_def, meffs, mdef_eff)) =
                                    provider_meta_by_id.get(s)
                                {
                                    return Some(RuntimeModelOption {
                                        supports_fast_mode: false,
                                        id: s.to_owned(),
                                        entry_id: Some(s.to_owned()),
                                        label: mlabel.clone(),
                                        provider_label: (!pname.is_empty()).then(|| pname.clone()),
                                        model_slug: Some(mlabel.clone()),
                                        supported_efforts: meffs.clone(),
                                        default_effort: mdef_eff
                                            .clone()
                                            .or_else(|| meffs.first().cloned()),
                                        is_default: *is_def,
                                    });
                                }
                                // Never expose raw unresolved UUID strings as model labels.
                                if looks_like_uuid(s) {
                                    return None;
                                }
                                Some(RuntimeModelOption {
                                    supports_fast_mode: false,
                                    id: s.to_owned(),
                                    entry_id: None,
                                    label: s.to_owned(),
                                    provider_label: None,
                                    model_slug: Some(s.to_owned()),
                                    supported_efforts: probe_efforts.clone(),
                                    default_effort: probe_efforts.first().cloned(),
                                    is_default: false,
                                })
                            } else if let Some(obj) = m.as_object() {
                                let id = obj.get("id").and_then(Value::as_str)?.to_owned();
                                let label = obj
                                    .get("label")
                                    .or_else(|| obj.get("displayName"))
                                    .or_else(|| obj.get("name"))
                                    .and_then(Value::as_str)
                                    .filter(|s| !s.trim().is_empty() && !looks_like_uuid(s))
                                    .map(str::to_owned)
                                    .or_else(|| {
                                        provider_meta_by_id.get(&id).map(|meta| meta.0.clone())
                                    })?;
                                let model_efforts: Vec<String> = obj
                                    .get("supportedReasoningEfforts")
                                    .or_else(|| obj.get("efforts"))
                                    .and_then(Value::as_array)
                                    .map(|ea| {
                                        ea.iter()
                                            .filter_map(Value::as_str)
                                            .map(str::to_owned)
                                            .collect()
                                    })
                                    .filter(|v: &Vec<String>| !v.is_empty())
                                    .map(|v| normalize_and_dedup_efforts(&v))
                                    .unwrap_or_else(|| probe_efforts.clone());
                                Some(RuntimeModelOption {
                                    supports_fast_mode: obj
                                        .get("supportsFastMode")
                                        .is_some_and(|v| *v == true),
                                    model_slug: obj
                                        .get("modelId")
                                        .and_then(Value::as_str)
                                        .filter(|s| !looks_like_uuid(s))
                                        .map(str::to_owned)
                                        .or_else(|| (!looks_like_uuid(&id)).then(|| id.clone())),
                                    entry_id: obj
                                        .get("entryId")
                                        .and_then(Value::as_str)
                                        .map(str::to_owned),
                                    id,
                                    label,
                                    provider_label: obj
                                        .get("providerLabel")
                                        .and_then(Value::as_str)
                                        .map(str::to_owned),
                                    default_effort: model_efforts.first().cloned(),
                                    supported_efforts: model_efforts,
                                    is_default: obj
                                        .get("isDefault")
                                        .and_then(Value::as_bool)
                                        .unwrap_or(false),
                                })
                            } else {
                                None
                            }
                        })
                        .collect()
                })
                .unwrap_or_default()
        };

        let mut matches = engines
            .iter()
            .enumerate()
            .filter(|(_, e)| probe_matches(probe, &e.id, &e.kind, e.acp_product_id.as_deref()));
        let target = matches.next().map(|(i, _)| i);
        if matches.next().is_some() {
            continue;
        }
        if let Some(i) = target {
            let target = &mut engines[i];
            target.diagnostic = probe["diagnostic"].as_str().map(str::to_owned);
            target.admitted = selectable_probe(probe);
            if !probe_models.is_empty() {
                target.models = probe_models;
            }
            target.supported_efforts = if probe_efforts.is_empty() {
                normalize_and_dedup_efforts(
                    &target
                        .models
                        .iter()
                        .flat_map(|m| m.supported_efforts.iter().cloned())
                        .collect::<Vec<_>>(),
                )
            } else {
                probe_efforts
            };
        } else if !kind.is_empty() && instances_val.is_none() {
            let acp_product_id = probe
                .get("acpProductId")
                .or_else(|| probe.get("manifestId"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let clean_inst = instance_id
                .filter(|s| !s.is_empty() && !s.contains(':'))
                .map(str::to_owned);
            engines.push(RuntimeEngineOption {
                diagnostic: None,
                id: instance_id.unwrap_or(kind).to_owned(),
                kind: kind.to_owned(),
                display_name: crate::ui::icons::runtime_brand_label(
                    acp_product_id.as_deref().unwrap_or(kind),
                ),
                instance_id: clean_inst,
                acp_product_id,
                admitted: selectable_probe(probe),
                models: probe_models,
                supported_efforts: probe_efforts,
            });
        }
    }

    // Ensure Peer Core engine exists and carries the human-readable `classic.llm.catalog` models
    // (guaranteeing ZERO UUIDs displayed even if `runtime.probe({ kind: "peer" })` returned raw entryIds).
    if !peer_models_from_catalog.is_empty() {
        let default_peer_efforts = peer_models_from_catalog
            .iter()
            .find(|m| m.is_default)
            .or_else(|| peer_models_from_catalog.first())
            .map(|m| m.supported_efforts.clone())
            .unwrap_or_default();
        if let Some(peer_eng) = engines
            .iter_mut()
            .find(|e| e.kind.eq_ignore_ascii_case("peer"))
        {
            peer_eng.models = peer_models_from_catalog;
            peer_eng.admitted = true;
            peer_eng.supported_efforts = default_peer_efforts;
        } else {
            engines.insert(
                0,
                RuntimeEngineOption {
                    diagnostic: None,
                    id: "peer".to_owned(),
                    kind: "peer".to_owned(),
                    display_name: "Peer Core".to_owned(),
                    instance_id: None,
                    acp_product_id: None,
                    admitted: true,
                    models: peer_models_from_catalog,
                    supported_efforts: default_peer_efforts,
                },
            );
        }
    }

    // Keep Peer Core pinned first so the default engine always leads cleanly.
    if let Some(pos) = engines
        .iter()
        .position(|e| e.kind.eq_ignore_ascii_case("peer"))
        && pos > 0
    {
        let peer_eng = engines.remove(pos);
        engines.insert(0, peer_eng);
    }

    RuntimeCatalogState {
        engines,
        loaded: true,
    }
}

/// Decodes `project.git.overview` into [`GitOverviewState`].
pub fn decode_git_overview(raw: &Value) -> GitOverviewState {
    let mode = raw
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("none")
        .to_owned();
    let repos = raw
        .get("repos")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|r| {
                    let repo_key = r.get("repoKey").and_then(Value::as_str)?.to_owned();
                    let name = r
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or(&repo_key)
                        .to_owned();
                    Some(GitRepoSummary {
                        repo_key,
                        name,
                        head_ref: r
                            .get("headRef")
                            .or_else(|| r.get("branch"))
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        default_base: r
                            .get("defaultBase")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        dirty: r.get("dirty").and_then(Value::as_bool).unwrap_or(false),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let mut default_bases = HashMap::new();
    if let Some(obj) = raw.get("defaultBases").and_then(Value::as_object) {
        for (k, v) in obj {
            if let Some(s) = v.as_str() {
                default_bases.insert(k.clone(), s.to_owned());
            }
        }
    }
    GitOverviewState {
        mode,
        repos,
        default_bases,
        candidate_branches: Vec::new(),
        managed_worktrees: Vec::new(),
    }
}

/// Decodes `input_prediction.request` response into an optional ghost candidate.
pub fn decode_input_prediction(
    request_id: &str,
    draft_version: i64,
    raw: &Value,
) -> Option<InputPredictionCandidate> {
    let cand = raw.get("candidate").unwrap_or(raw);
    let kind = cand.get("kind").and_then(Value::as_str)?;
    let text = match kind {
        "next_turn" => cand.get("text").and_then(Value::as_str)?,
        "continuation" => cand.get("suffix").and_then(Value::as_str)?,
        _ => return None,
    };
    if text.is_empty() {
        return None;
    }
    Some(InputPredictionCandidate {
        request_id: request_id.to_owned(),
        kind: kind.to_owned(),
        text: text.to_owned(),
        draft_version,
    })
}

pub(super) fn selectable_probe(probe: &serde_json::Value) -> bool {
    probe["admitted"] == true
        && probe["protocolState"] == "passed"
        && probe["installState"] == "installed"
        && ((probe["state"] == "connected"
            && probe["kind"] == "acp"
            && probe["configured"] == true
            && probe["authState"] == "unknown")
            || (probe["state"] == "ready"
                && matches!(
                    probe["authState"].as_str(),
                    Some("authenticated" | "not_applicable" | "anonymous_allowed")
                )))
}
#[test]
fn admission_does_not_prove_authentication() {
    let mut probe = serde_json::json!({"admitted":true,"state":"ready","installState":"installed","protocolState":"passed","authState":"authenticated"});
    assert!(selectable_probe(&probe));
    for state in ["unknown", "auth_required"] {
        probe["authState"] = state.into();
        assert!(!selectable_probe(&probe));
    }
}

//! Strongly typed dynamic runtime/model/effort catalog, permission access policy,
//! Git worktree baseline, and ADR 115 input-prediction RPC payloads matching
//! `crates/peer-core-rpc/src/` (`runtime_rpc.rs`, `fs_rpc/git.rs`, `project_bot.rs`,
//! `input_prediction_rpc.rs`).
//!
//! Zero model IDs or reasoning effort levels are hardcoded here — all selectable
//! options are hydrated dynamically from Peer Core probes and catalogs.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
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

/// Native values carry the exact wire choices. Older providers only sent the
/// coarser levels. Match Core's order of preference in all directory views.
pub(super) fn provider_efforts(p: &Provider) -> &[String] {
    p.reasoning_effort_values
        .as_deref()
        .filter(|values| values.iter().any(|s| !s.trim().is_empty()))
        .or(p.reasoning_effort_levels.as_deref())
        .unwrap_or_default()
}

/// Keep one *declared* value for each synonym. In particular xhigh and max
/// are independently selectable wire values, even on the same model.
pub fn normalize_and_dedup_efforts(raw_efforts: &[String]) -> Vec<String> {
    const ORDER: &[&[&str]] = &[
        &["default", "auto"],
        &["off", "none", "minimal"],
        &["low"],
        &["medium", "med"],
        &["high"],
        &["xhigh", "very_high", "extra_high"],
        &["max"],
    ];
    let mut buckets = [None; ORDER.len()];
    let mut custom = Vec::new();
    let mut seen = HashSet::new();
    for raw in raw_efforts
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        let lower = raw.to_ascii_lowercase();
        if let Some((rank, aliases)) = ORDER
            .iter()
            .enumerate()
            .find(|(_, a)| a.contains(&lower.as_str()))
        {
            if buckets[rank].is_none() || aliases[0] == lower {
                buckets[rank] = Some(raw);
            }
        } else if seen.insert(lower) {
            custom.push(raw);
        }
    }
    buckets
        .into_iter()
        .flatten()
        .chain(custom)
        .map(str::to_owned)
        .collect()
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
    // A product picker may coalesce aliases. A fixed roster binding may not.
    pub roster_instances: Option<Vec<RuntimeEngineOption>>,
    pub loaded: bool,
}

impl RuntimeCatalogState {
    pub(crate) fn roster_engines(&self) -> &[RuntimeEngineOption] {
        self.roster_instances.as_deref().unwrap_or(&self.engines)
    }

    /// Only Core's built-in Peer id has a documented legacy alias.
    pub fn roster_engine(&self, id: &str) -> Option<&RuntimeEngineOption> {
        if id.trim().is_empty() {
            return None;
        }
        let engines = self.roster_engines();
        engines
            .iter()
            .find(|e| e.instance_id.as_deref() == Some(id))
            .or_else(|| {
                engines
                    .iter()
                    .find(|e| e.instance_id.is_none() && e.id == id && id.starts_with("local:"))
            })
            .or_else(|| {
                engines.iter().find(|e| {
                    e.kind == "peer"
                        && matches!(id, "peer-builtin" | "local:peer")
                        && matches!(
                            e.instance_id.as_deref().unwrap_or(&e.id),
                            "peer" | "local:peer" | "peer-builtin"
                        )
                })
            })
    }

    pub fn engine_for_binding(
        &self,
        binding: Option<&RuntimeBinding>,
    ) -> Option<&RuntimeEngineOption> {
        let mut candidates = self.engines.iter().filter(|e| {
            let Some(b) = binding else {
                return e.kind.eq_ignore_ascii_case("peer");
            };
            e.kind.eq_ignore_ascii_case(&b.kind)
                && b.instance_id
                    .as_deref()
                    .is_none_or(|id| e.instance_id.as_deref() == Some(id) || e.id == id)
                && b.acp_product_id.as_deref().is_none_or(|product| {
                    e.acp_product_id.as_deref().is_some_and(|p| {
                        normalize_engine_product_token(p) == normalize_engine_product_token(product)
                    })
                })
        });
        let candidate = candidates.next()?;
        candidates.next().is_none().then_some(candidate)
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

pub use peer_contract::common::{InputPredictionRequest, SetConversationRuntimeRequest};
/// Decoded ghost prediction suggestion from `input_prediction.request`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InputPredictionCandidate {
    pub request_id: String,
    pub kind: String,
    pub text: String,
    pub draft_version: i64,
}

use peer_contract::{
    model_catalog::ModelCatalogEntry,
    responses::{ProbeResult, Provider},
    wire::{ManifestCatalog, RuntimeCatalog},
};
pub fn decode_runtime_catalog(
    list: Option<&RuntimeCatalog>,
    instances: Option<&Instances>,
    probes: &[ProbeResult],
) -> RuntimeCatalogState {
    decode_runtime_catalog_with_llm(list, instances, None, probes, None, None)
}

/// Canonicalizes an engine product / manifest identifier so `"grok_build"` and
/// `"grok-build"` collapse onto the exact same identity key (r45f Fix 14).
pub(crate) fn normalize_engine_product_token(raw: &str) -> String {
    raw.trim().to_ascii_lowercase().replace('_', "-")
}

fn is_auto_or_default_instance_id(instance_id: Option<&str>, norm_prod: &str) -> bool {
    let Some(raw) = instance_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    let lower = raw.to_ascii_lowercase();
    if lower.starts_with("nsh-engine-")
        || lower.starts_with("discovered:")
        || lower.starts_with("local:")
        || lower == "peer-builtin"
        || lower.ends_with("-default")
        || lower.ends_with("_default")
    {
        return true;
    }
    let norm_id = normalize_engine_product_token(raw);
    !norm_prod.is_empty() && norm_id == norm_prod
}

/// Computes a stable deduplication key for an execution engine row.
/// Official / default / auto-discovered duplicate instances (e.g. `nsh-engine-*` +
/// `grok-build-default` both referencing `grok_build` / `Grok Build`) collapse into
/// a single row while distinct user-named multi-account installations (e.g. `alpha`
/// vs `beta`) and custom ACP servers remain separate.
pub(crate) fn canonical_engine_dedup_key(
    kind: &str,
    acp_product_id: Option<&str>,
    instance_id: Option<&str>,
    display_name: &str,
) -> (String, String, String) {
    let norm_kind = normalize_engine_product_token(kind);
    let norm_prod = acp_product_id
        .map(normalize_engine_product_token)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| norm_kind.clone());
    let norm_name = display_name.trim().to_ascii_lowercase();
    if is_auto_or_default_instance_id(instance_id, &norm_prod) {
        if norm_prod == "custom-acp" {
            (norm_kind, norm_prod, norm_name)
        } else {
            (norm_kind, norm_prod, String::new())
        }
    } else {
        let norm_id = instance_id
            .map(normalize_engine_product_token)
            .unwrap_or_default();
        (norm_kind, norm_prod, format!("inst:{norm_id}"))
    }
}

fn engine_completeness_score(e: &RuntimeEngineOption) -> (u8, usize, usize, u8) {
    let has_models = usize::from(!e.models.is_empty());
    let is_named_default = u8::from(
        e.instance_id
            .as_deref()
            .is_some_and(|id| !id.starts_with("nsh-engine-")),
    );
    (
        u8::from(e.admitted),
        e.models.len() + has_models,
        e.supported_efforts.len(),
        is_named_default,
    )
}

pub(crate) fn dedup_runtime_engines(engines: Vec<RuntimeEngineOption>) -> Vec<RuntimeEngineOption> {
    let mut out: Vec<RuntimeEngineOption> = Vec::with_capacity(engines.len());
    let mut index_by_key: HashMap<(String, String, String), usize> = HashMap::new();
    for eng in engines {
        let key = canonical_engine_dedup_key(
            &eng.kind,
            eng.acp_product_id.as_deref(),
            eng.instance_id.as_deref().or(Some(eng.id.as_str())),
            &eng.display_name,
        );
        if let Some(&pos) = index_by_key.get(&key) {
            let existing = &mut out[pos];
            if engine_completeness_score(&eng) > engine_completeness_score(existing) {
                let mut winner = eng;
                if winner.models.is_empty() && !existing.models.is_empty() {
                    winner.models = std::mem::take(&mut existing.models);
                }
                if winner.supported_efforts.is_empty() && !existing.supported_efforts.is_empty() {
                    winner.supported_efforts = std::mem::take(&mut existing.supported_efforts);
                }
                if winner.acp_product_id.is_none() {
                    winner.acp_product_id = existing.acp_product_id.take();
                }
                winner.admitted = winner.admitted || existing.admitted;
                *existing = winner;
            } else {
                existing.admitted = existing.admitted || eng.admitted;
                if existing.models.is_empty() && !eng.models.is_empty() {
                    existing.models = eng.models;
                }
                if existing.supported_efforts.is_empty() && !eng.supported_efforts.is_empty() {
                    existing.supported_efforts = eng.supported_efforts;
                }
                if existing.acp_product_id.is_none() {
                    existing.acp_product_id = eng.acp_product_id;
                }
            }
        } else {
            index_by_key.insert(key, out.len());
            out.push(eng);
        }
    }
    out
}

pub fn decode_runtime_catalog_with_llm(
    list_val: Option<&RuntimeCatalog>,
    instances_val: Option<&Instances>,
    manifests_val: Option<&ManifestCatalog>,
    probes: &[ProbeResult],
    llm_catalog_val: Option<&[ModelCatalogEntry]>,
    llm_providers_val: Option<&[Provider]>,
) -> RuntimeCatalogState {
    let mut engines: Vec<RuntimeEngineOption> = Vec::new();
    let directory = RuntimeDirectory::decode(instances_val, manifests_val);
    for (item, manifest, identity) in directory.entries() {
        let kind = &identity.kind;
        let raw_instance_id = identity
            .instance_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty());
        let instance_id = raw_instance_id
            .filter(|id| !id.contains(':'))
            .map(str::to_owned);
        let acp_product_id = item.acp_product_id.clone().or_else(|| {
            kind.eq_ignore_ascii_case("acp")
                .then(|| identity.manifest_id.clone())
                .flatten()
        });
        let id = raw_instance_id
            .map(str::to_owned)
            .or_else(|| acp_product_id.clone())
            .unwrap_or_else(|| kind.clone());
        if engines.iter().any(|e| {
            e.id == id
                || (instance_id.is_some() && e.instance_id == instance_id)
                || (kind.eq_ignore_ascii_case("peer") && e.kind.eq_ignore_ascii_case("peer"))
        }) {
            continue;
        }
        let display_name = runtime_name(item, manifest, kind);
        engines.push(RuntimeEngineOption {
            diagnostic: None,
            id,
            kind: kind.clone(),
            display_name,
            instance_id,
            acp_product_id,
            admitted: item.admitted.or(item.enabled).unwrap_or(false),
            models: vec![],
            supported_efforts: vec![],
        });
    }
    if let Some(list_root) = list_val {
        for item in &list_root.instances {
            let Some(kind) = item.kind.as_deref() else {
                continue;
            };
            let raw_instance_id = item.instance_id.as_deref().filter(|s| !s.is_empty());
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

    let providers = llm_providers_val.unwrap_or_default();
    let mut peer_models_from_catalog = Vec::new();
    for model in llm_catalog_val.unwrap_or_default() {
        // This build has one process-local model and no saved provider.
        // Only a successful empty directory and a live, unique catalog can
        // describe it. Never create an entry ID or persist an engine choice.
        let temporary = cfg!(feature = "local-selftest")
            && model.entry_id.is_none()
            && model.available
            && !model.provider_id.is_empty()
            && !model.model_id.trim().is_empty()
            && llm_catalog_val.is_some_and(|entries| entries.len() == 1)
            && llm_providers_val.is_some_and(|entries| entries.is_empty());
        let Some(entry_id) = model
            .entry_id
            .as_ref()
            .filter(|id| !id.trim().is_empty())
            .or_else(|| temporary.then_some(&model.provider_id))
        else {
            continue;
        };
        // Independent catalog reads must never resurrect a deleted/replaced entry.
        let provider = providers.iter().find(|p| {
            &p.id == entry_id
                && p.enabled != Some(false)
                && p.group_id
                    .as_deref()
                    .is_none_or(|group| group == model.provider_id)
                && p.model.as_deref().is_none_or(|slug| slug == model.model_id)
        });
        if llm_providers_val.is_some() && provider.is_none() && !temporary {
            continue;
        }
        let model_slug = (!looks_like_uuid(&model.model_id) && !model.model_id.trim().is_empty())
            .then(|| model.model_id.clone());
        let id = model_slug
            .as_ref()
            .filter(|_| !model.provider_id.is_empty())
            .map(|slug| format!("{}::{slug}", model.provider_id))
            .unwrap_or_else(|| entry_id.clone());
        let (short, channel) = model
            .display_name
            .split_once(" · ")
            .unwrap_or((&model.display_name, ""));
        let visible = |s: &&str| !s.is_empty() && !looks_like_uuid(s);
        let label = provider
            .and_then(|p| p.model_label.as_deref())
            .filter(visible)
            .or(Some(short).filter(visible))
            .or(model_slug.as_deref())
            .unwrap_or("已配置模型")
            .to_string();
        let provider_label = provider
            .and_then(|p| p.name.as_deref())
            .filter(visible)
            .or(Some(channel).filter(visible))
            .map(str::to_owned);
        let efforts = if model.supported_reasoning_efforts.is_empty() {
            provider.map(provider_efforts).unwrap_or_default()
        } else {
            &model.supported_reasoning_efforts
        };
        let supported_efforts = normalize_and_dedup_efforts(efforts);
        let default_effort = (!model.default_reasoning_effort.is_empty())
            .then(|| model.default_reasoning_effort.clone())
            .or_else(|| supported_efforts.first().cloned());
        peer_models_from_catalog.push(RuntimeModelOption {
            supports_fast_mode: model.supports_fast_mode,
            id,
            entry_id: model.entry_id.clone(),
            label,
            provider_label,
            model_slug,
            supported_efforts,
            default_effort,
            is_default: temporary || provider.and_then(|p| p.is_default).unwrap_or_default(),
        });
    }
    if peer_models_from_catalog.is_empty() {
        for p in providers {
            if p.enabled == Some(false) {
                continue;
            }
            let Some(slug) = p
                .model
                .as_deref()
                .filter(|m| !m.is_empty() && !looks_like_uuid(m))
            else {
                continue;
            };
            let supported_efforts = normalize_and_dedup_efforts(provider_efforts(p));
            peer_models_from_catalog.push(RuntimeModelOption {
                supports_fast_mode: false,
                id: p
                    .group_id
                    .as_ref()
                    .map(|g| format!("{g}::{slug}"))
                    .unwrap_or_else(|| p.id.clone()),
                entry_id: Some(p.id.clone()),
                label: p
                    .model_label
                    .clone()
                    .filter(|s| !looks_like_uuid(s))
                    .unwrap_or_else(|| slug.into()),
                provider_label: p.name.clone(),
                model_slug: Some(slug.into()),
                default_effort: p
                    .reasoning_default_effort
                    .clone()
                    .or_else(|| supported_efforts.first().cloned()),
                supported_efforts,
                is_default: p.is_default.unwrap_or(false),
            });
        }
    }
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

    for probe in probes {
        let kind = probe.kind.as_str();
        let instance_id = Some(probe.instance_id.as_str()).filter(|v| !v.is_empty());
        let admitted = probe.admitted;
        let caps = probe.capabilities.as_ref();
        let probe_efforts =
            normalize_and_dedup_efforts(caps.map(|c| c.efforts.as_slice()).unwrap_or_default());
        let mut probe_models = Vec::new();
        for model in probe.routing_models.iter().flatten() {
            let efforts = if model.reasoning_effort_levels.is_empty() {
                probe_efforts.clone()
            } else {
                normalize_and_dedup_efforts(&model.reasoning_effort_levels)
            };
            probe_models.push(RuntimeModelOption {
                supports_fast_mode: model.supports_fast_mode,
                id: model.id.clone(),
                entry_id: None,
                model_slug: Some(model.id.clone()),
                label: model.label.clone(),
                provider_label: None,
                default_effort: model
                    .default_reasoning_effort
                    .clone()
                    .or_else(|| efforts.first().cloned()),
                supported_efforts: efforts,
                is_default: false,
            });
        }
        if probe_models.is_empty() {
            for model in caps
                .into_iter()
                .flat_map(|c| &c.models)
                .filter(|id| !looks_like_uuid(id))
            {
                probe_models.push(RuntimeModelOption {
                    supports_fast_mode: false,
                    id: model.clone(),
                    entry_id: None,
                    model_slug: Some(model.clone()),
                    label: model.clone(),
                    provider_label: None,
                    default_effort: probe_efforts.first().cloned(),
                    supported_efforts: probe_efforts.clone(),
                    is_default: false,
                });
            }
        }
        if let Some(target) = engines.iter_mut().find(|e| match instance_id {
            Some(iid) => e.instance_id.as_deref() == Some(iid) || e.id == iid,
            None => !kind.is_empty() && e.kind.eq_ignore_ascii_case(kind),
        }) {
            target.admitted = admitted || !probe_models.is_empty();
            if !probe_models.is_empty() {
                target.models = probe_models;
            }
            if !probe_efforts.is_empty() {
                target.supported_efforts = probe_efforts;
            }
        } else if !kind.is_empty() {
            let acp_product_id = probe.manifest_id.clone();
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
                admitted: admitted || !probe_models.is_empty(),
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
    } else if llm_providers_val.is_some_and(|entries| entries.is_empty()) {
        // An empty model directory is not evidence that a runtime probe can
        // supply a usable Peer model. Keep only the discovered engine.
        for e in engines.iter_mut().filter(|e| e.kind == "peer") {
            e.admitted = false;
            e.models.clear();
            e.supported_efforts.clear();
        }
    }

    // Deduplicate engines by canonical product identity (e.g. `grok_build` / `grok-build`
    // with duplicate instance rows) keeping the most complete/admitted entry (r45f Fix 14).
    let instances = engines;
    let mut engines = dedup_runtime_engines(instances.clone());
    let roster_instances = (instances.len() != engines.len()).then_some(instances);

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
        roster_instances,
        engines,
        loaded: true,
    }
}

/// Decodes `project.git.overview` into [`GitOverviewState`].
pub fn decode_git_overview(raw: peer_contract::responses::GitOverview) -> GitOverviewState {
    let default_bases = raw.default_bases.unwrap_or_default();
    let repos = raw
        .repos
        .unwrap_or_default()
        .into_iter()
        .filter_map(|r| {
            let key = r.repo_key?;
            Some(GitRepoSummary {
                name: r.name.unwrap_or_else(|| key.clone()),
                head_ref: r.branch,
                default_base: default_bases.get(&key).cloned(),
                dirty: r.clean == Some(false),
                repo_key: key,
            })
        })
        .collect();
    GitOverviewState {
        mode: raw.mode.unwrap_or_else(|| "none".into()),
        repos,
        default_bases: default_bases.into_iter().collect(),
        candidate_branches: Vec::new(),
        managed_worktrees: Vec::new(),
    }
}
/// Decodes `input_prediction.request` response into an optional ghost candidate.
pub fn decode_input_prediction(
    request_id: &str,
    draft_version: i64,
    raw: peer_contract::wire::Prediction,
) -> Option<InputPredictionCandidate> {
    let (kind, text, suffix) = match raw.candidate {
        Some(c) => (c.kind, c.text, c.suffix),
        None => (raw.kind?, raw.text, raw.suffix),
    };
    let text = match kind.as_str() {
        "next_turn" => text?,
        "continuation" => suffix?,
        _ => return None,
    };
    (!text.is_empty()).then(|| InputPredictionCandidate {
        request_id: request_id.into(),
        kind,
        text,
        draft_version,
    })
}

use peer_contract::{
    RuntimeIdentity,
    wire::{Instance, Instances, Manifest},
};
pub(super) struct RuntimeDirectory {
    pub instances: Instances,
    manifests: HashMap<String, Manifest>,
}
pub(super) fn runtime_name(item: &Instance, manifest: Option<&Manifest>, kind: &str) -> String {
    item.display_name
        .as_ref()
        .or(item.name.as_ref())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| manifest.and_then(|m| m.display_name.as_ref().or(m.name.as_ref())))
        .cloned()
        .unwrap_or_else(|| {
            crate::ui::icons::runtime_brand_label(
                item.manifest_id
                    .as_deref()
                    .or(item.acp_product_id.as_deref())
                    .unwrap_or(kind),
            )
        })
}
impl RuntimeDirectory {
    pub fn decode(instances: Option<&Instances>, manifests: Option<&ManifestCatalog>) -> Self {
        let manifests = manifests
            .into_iter()
            .flat_map(|m| &m.manifests)
            .map(|m| (m.id.clone(), m.clone()))
            .collect();
        Self {
            manifests,
            instances: instances.cloned().unwrap_or_default(),
        }
    }
    pub fn entries(&self) -> impl Iterator<Item = (&Instance, Option<&Manifest>, RuntimeIdentity)> {
        self.instances
            .instances
            .iter()
            .chain(&self.instances.discovered_instances)
            .filter_map(|item| {
                let manifest_id = item.manifest_id.as_ref().or(item.acp_product_id.as_ref());
                let manifest = manifest_id.and_then(|m| self.manifests.get(m));
                let kind = item
                    .kind
                    .as_deref()
                    .filter(|k| !k.trim().is_empty())
                    .or_else(|| manifest.and_then(|m| m.kind.as_deref()))
                    .or_else(|| match manifest?.transport.as_deref()? {
                        "peer_native" => Some("peer"),
                        "codex_app_server" => Some("codex"),
                        "claude_stream_json" => Some("claude_code"),
                        "acp_stdio" => Some("acp"),
                        _ => None,
                    });
                let Some(kind) = kind.filter(|k| !k.trim().is_empty()) else {
                    eprintln!(
                        "runtime.instances.list: missing protocol kind and manifest transport"
                    );
                    return None;
                };
                Some((
                    item,
                    manifest,
                    RuntimeIdentity {
                        manifest_id: manifest_id.cloned(),
                        instance_id: item.instance_id.clone(),
                        kind: kind.to_owned(),
                    },
                ))
            })
    }
}

pub(crate) fn probe_current(instances: Option<&Instances>, revision: Option<u64>) -> bool {
    revision.is_none_or(|r| Some(r) == instances.and_then(|v| v.revision))
}

#[cfg(test)]
mod identity_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn empty_directory_keeps_the_builtin_engine_without_admitting_a_model() {
        let instances = serde_json::from_value(json!({"instances":[{
            "instanceId":"peer","manifestId":"peer","enabled":true
        }]}))
        .unwrap();
        let manifests = serde_json::from_value(json!({"manifests":[{
            "id":"peer","displayName":"Peer Core","transport":"peer_native"
        }]}))
        .unwrap();
        let state = decode_runtime_catalog_with_llm(
            None,
            Some(&instances),
            Some(&manifests),
            &[],
            Some(&[]),
            Some(&[]),
        );
        assert_eq!(state.engines.len(), 1);
        let engine = &state.engines[0];
        assert_eq!(engine.kind, "peer");
        assert!(!engine.admitted && engine.models.is_empty());
        let missing = decode_runtime_catalog_with_llm(None, None, None, &[], Some(&[]), Some(&[]));
        assert!(missing.engines.is_empty());
    }

    #[test]
    fn a_probe_only_updates_its_matching_installation() {
        let instances=serde_json::from_value(json!({"instances":[{"instanceId":"a","manifestId":"vendor","enabled":true},{"instanceId":"b","manifestId":"vendor","enabled":true}]})).unwrap();
        let manifests = serde_json::from_value(
            json!({"manifests":[{"id":"vendor","displayName":"Vendor","transport":"acp_stdio"}]}),
        )
        .unwrap();
        let probe = serde_json::from_value(json!({"kind":"acp","instanceId":"b","admitted":false}))
            .unwrap();
        let state = decode_runtime_catalog_with_llm(
            None,
            Some(&instances),
            Some(&manifests),
            &[probe],
            None,
            None,
        );
        assert!(state.engines.iter().find(|e| e.id == "a").unwrap().admitted);
        assert!(!state.engines.iter().find(|e| e.id == "b").unwrap().admitted);
    }

    #[test]
    fn transport_resolves_protocol_without_using_brand_as_kind() {
        let i = json!({"instances":[{"instanceId":"custom_1","manifestId":"vendor_tool","enabled":true},{"manifestId":"orphan"}]});
        let m = json!({"manifests":[{"id":"vendor_tool","displayName":"Tool","transport":"acp_stdio"}]});
        let d = RuntimeDirectory::decode(
            Some(&serde_json::from_value(i).unwrap()),
            Some(&serde_json::from_value(m).unwrap()),
        );
        let rows = d.entries().collect::<Vec<_>>();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].2.kind, "acp");
        assert_eq!(rows[0].2.manifest_id.as_deref(), Some("vendor_tool"));
        assert_eq!(rows[0].2.instance_id.as_deref(), Some("custom_1"));
    }
}

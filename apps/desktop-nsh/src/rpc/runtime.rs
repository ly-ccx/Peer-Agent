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
use std::collections::HashMap;

use crate::rpc::RuntimeBinding;

/// Single dynamically discovered model option returned by Peer Core.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeModelOption {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub provider_label: Option<String>,
    /// Supported reasoning effort tiers advertised dynamically by Core for this model.
    #[serde(default)]
    pub supported_efforts: Vec<String>,
    #[serde(default)]
    pub default_effort: Option<String>,
}

/// Single dynamically discovered execution engine entry (`Peer Core`, local Codex,
/// Claude Code, OpenCode, Gemini CLI, or ACP instances).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeEngineOption {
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
            && let Some(m) = self.models.iter().find(|m| m.id == mid)
            && !m.supported_efforts.is_empty()
        {
            return m.supported_efforts.clone();
        }
        self.supported_efforts.clone()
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
    SessionOnly,
    ReadOnly,
}

impl WorkspaceAccessLevel {
    pub fn from_api_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "full_access" | "full" | "allow_all" => Self::FullAccess,
            "read_only" | "readonly" | "deny_write" => Self::ReadOnly,
            _ => Self::SessionOnly,
        }
    }

    pub const fn as_api_str(self) -> &'static str {
        match self {
            Self::FullAccess => "full_access",
            Self::SessionOnly => "session_only",
            Self::ReadOnly => "read_only",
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

/// Decodes `runtime.list` + `runtime.instances.list` + per-kind `runtime.probe`
/// responses into a purely dynamic [`RuntimeCatalogState`] (zero hardcoded models/efforts).
pub fn decode_runtime_catalog(
    list_val: Option<&Value>,
    instances_val: Option<&Value>,
    probes: &[Value],
) -> RuntimeCatalogState {
    let mut engines: Vec<RuntimeEngineOption> = Vec::new();

    if let Some(inst_root) = instances_val {
        let mut all_entries: Vec<&Value> = Vec::new();
        for key in ["instances", "discoveredInstances"] {
            if let Some(arr) = inst_root.get(key).and_then(Value::as_array) {
                all_entries.extend(arr.iter());
            }
        }
        for item in all_entries {
            let Some(kind) = item
                .get("kind")
                .or_else(|| item.get("runtimeKind"))
                .and_then(Value::as_str)
            else {
                continue;
            };
            let instance_id = item
                .get("instanceId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let acp_product_id = item
                .get("acpProductId")
                .or_else(|| item.get("manifestId"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let id = instance_id
                .clone()
                .or_else(|| acp_product_id.clone())
                .unwrap_or_else(|| kind.to_owned());
            if engines.iter().any(|e| e.id == id) {
                continue;
            }
            let display_name = item
                .get("displayName")
                .or_else(|| item.get("name"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    crate::ui::icons::runtime_brand_label(acp_product_id.as_deref().unwrap_or(kind))
                });
            let admitted = item
                .get("enabled")
                .or_else(|| item.get("admitted"))
                .and_then(Value::as_bool)
                .unwrap_or(true);
            engines.push(RuntimeEngineOption {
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
            let instance_id = item
                .get("instanceId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let id = instance_id.clone().unwrap_or_else(|| kind.to_owned());
            if engines
                .iter()
                .any(|e| e.id == id || e.kind.eq_ignore_ascii_case(kind))
            {
                continue;
            }
            engines.push(RuntimeEngineOption {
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

    // Merge capabilities (dynamic models & dynamic reasoning efforts) from each probe result.
    for probe in probes {
        let kind = probe.get("kind").and_then(Value::as_str).unwrap_or("");
        let instance_id = probe.get("instanceId").and_then(Value::as_str);
        let admitted = probe
            .get("admitted")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let caps = probe.get("capabilities");
        let probe_efforts: Vec<String> = caps
            .and_then(|c| c.get("efforts"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let probe_models: Vec<RuntimeModelOption> = caps
            .and_then(|c| c.get("models"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| {
                        if let Some(s) = m.as_str() {
                            Some(RuntimeModelOption {
                                id: s.to_owned(),
                                label: s.to_owned(),
                                provider_label: None,
                                supported_efforts: probe_efforts.clone(),
                                default_effort: probe_efforts.first().cloned(),
                            })
                        } else if let Some(obj) = m.as_object() {
                            let id = obj.get("id").and_then(Value::as_str)?.to_owned();
                            let label = obj
                                .get("label")
                                .or_else(|| obj.get("name"))
                                .and_then(Value::as_str)
                                .unwrap_or(&id)
                                .to_owned();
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
                                .unwrap_or_else(|| probe_efforts.clone());
                            Some(RuntimeModelOption {
                                id,
                                label,
                                provider_label: obj
                                    .get("providerLabel")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned),
                                default_effort: model_efforts.first().cloned(),
                                supported_efforts: model_efforts,
                            })
                        } else {
                            None
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();

        if let Some(target) = engines.iter_mut().find(|e| {
            instance_id.is_some_and(|iid| e.instance_id.as_deref() == Some(iid) || e.id == iid)
                || (!kind.is_empty() && e.kind.eq_ignore_ascii_case(kind))
        }) {
            target.admitted = admitted || !probe_models.is_empty();
            if !probe_models.is_empty() {
                target.models = probe_models;
            }
            if !probe_efforts.is_empty() {
                target.supported_efforts = probe_efforts;
            }
        }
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

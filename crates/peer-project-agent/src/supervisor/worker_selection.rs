use super::*;

pub(super) fn resolve_confined_criterion_path(
    ws_root: &Path,
    canon_root: &Path,
    rel_path: &str,
) -> Option<PathBuf> {
    if rel_path.is_empty() {
        return None;
    }
    let direct = ws_root.join(rel_path);
    if let Ok(canon) = fs::canonicalize(&direct)
        && canon.starts_with(canon_root)
    {
        return Some(canon);
    }
    // Multi-repo workspace fallback: when the bound workspace contains child repo folders
    // (e.g. `peer-dev/Peer-Agent/...`), resolve an unambiguous unique child match confined
    // strictly inside `canon_root`.
    if Path::new(rel_path).is_absolute() {
        return None;
    }
    let mut matches = Vec::new();
    let entries = fs::read_dir(ws_root).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let child = entry.path();
        if !child.is_dir() {
            continue;
        }
        if let Ok(canon) = fs::canonicalize(child.join(rel_path))
            && canon.starts_with(canon_root)
        {
            matches.push(canon);
            if matches.len() > 1 {
                return None;
            }
        }
    }
    matches.into_iter().next()
}

/// The native worker hosts share the same frozen selection. Coordinated
/// legacy plans load their binding through the goal runner.
pub fn frozen_worker_selection(origin: &Value) -> Option<&Value> {
    if origin["coordinationBinding"].is_object() {
        return None;
    }
    let worker = &origin["modelSelection"]["worker"];
    let provider = worker["providerId"].as_str()?;
    let model = worker["modelId"].as_str()?;
    (!provider.is_empty()
        && provider != "native"
        && !model.is_empty()
        && (model != "default" || worker["modelProviderId"] != provider))
        .then_some(worker)
}

pub(super) fn normalize_model_selection_slot(raw: &Value) -> Value {
    let model_id = raw["modelId"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("default");
    let provider_id = raw["providerId"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            raw["modelProviderId"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("native");
    let model_provider_id = raw["modelProviderId"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(provider_id);
    let family = raw["family"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if model_id.contains("claude") {
                "anthropic"
            } else if model_id.contains("gemini") {
                "google"
            } else {
                "openai"
            }
        });
    let mut slot = json!({
        "providerId": provider_id,
        "modelId": model_id,
        "modelProviderId": model_provider_id,
        "family": family,
    });
    if let Some(effort) = raw["reasoningEffort"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        slot["reasoningEffort"] = json!(effort);
    }
    if let Some(runtime) = raw["runtimeId"].as_str() {
        slot["runtimeId"] = json!(runtime);
    }
    if let Some(fast) = raw["fastMode"].as_bool() {
        slot["fastMode"] = json!(fast);
    }
    slot
}

pub(super) fn canonical_model_selection_snapshot(worker_raw: &Value, resolved_at: &str) -> Value {
    let worker = normalize_model_selection_slot(worker_raw);
    let mut verifier = worker.clone();
    verifier["sameFamilyAsWorker"] = json!(true);
    json!({
        "worker": worker,
        "explorer": worker,
        "verifier": verifier,
        "source": {
            "worker": "auto",
            "explorer": "auto",
            "verifier": "auto",
        },
        "resolvedAt": resolved_at,
    })
}

pub(super) fn placeholder_model_name(value: &str) -> bool {
    let trimmed = value.trim();
    trimmed.is_empty() || trimmed.eq_ignore_ascii_case("default")
}

fn is_placeholder_provider(value: &str) -> bool {
    placeholder_model_name(value) || value.eq_ignore_ascii_case("native")
}

/// A slot the dispatcher did not choose. `{ modelProviderId: "m-1" }` is explicit
/// even without a model id; `"default"` plus a native provider is not.
pub(super) fn worker_slot_is_unspecified(raw: &Value) -> bool {
    if let Some(text) = raw.as_str() {
        return placeholder_model_name(text);
    }
    if !raw.is_object() {
        return true;
    }
    let model = raw["modelId"].as_str().unwrap_or("").trim();
    if !placeholder_model_name(model) {
        return false;
    }
    let provider = raw["modelProviderId"]
        .as_str()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .or_else(|| {
            raw["providerId"]
                .as_str()
                .map(str::trim)
                .filter(|id| !id.is_empty())
        });
    provider.is_none_or(is_placeholder_provider)
}

/// Peer dispatches with no override used to freeze the placeholder `"default"`.
/// Persist the same role resolution the episode loads when nothing is frozen.
pub(super) fn resolved_dispatch_worker_selection(
    home: &Path,
    read_only: bool,
    peer: bool,
    profile_policy: Option<&Value>,
    explicit: &Value,
) -> Value {
    if !peer || !worker_slot_is_unspecified(explicit) {
        return explicit.clone();
    }
    peer_runtime::model_catalog::resolve_role_model(
        home,
        if read_only {
            "explorer"
        } else {
            "session_worker"
        },
        profile_policy,
        None,
        None,
        None,
        false,
    )
    .map(|selection| selection.selection)
    .unwrap_or_else(|_| explicit.clone())
}

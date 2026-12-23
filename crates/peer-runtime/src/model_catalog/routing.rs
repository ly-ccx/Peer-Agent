use super::{exec::*, text};
use crate::{
    harness::RuntimeCatalog,
    manifest::{FrozenRuntimeInstance, ManifestCatalog, RuntimeInstanceStore, preset},
};
use peer_protocol::{
    model_routing::{PEER_ROUTING_RUNTIME, RoutingTargetBinding},
    runtime_harness::{RuntimeBinding, RuntimeKind},
    runtime_manifest::RuntimeTransport,
};
use serde_json::Value;
use std::{collections::HashSet, path::Path};

pub enum RoutedRoleTarget {
    Peer(ExecSelection),
    External {
        binding: RuntimeBinding,
        family: String,
        instance: FrozenRuntimeInstance,
    },
}

fn background(role: &str) -> bool {
    matches!(
        role,
        "memory_curator" | "compactor" | "objective_probe" | "input_predictor"
    )
}

struct Route {
    targets: Vec<RoutingTargetBinding>,
    vision: bool,
    peer_default_fallback: bool,
    prefer_different: bool,
}

fn target(value: &Value) -> Option<RoutingTargetBinding> {
    let mut target: RoutingTargetBinding = serde_json::from_value(value.clone()).ok()?;
    target.runtime_id = target.runtime_id.filter(|id| !id.is_empty());
    target.model_id = target.model_id.filter(|id| !id.is_empty());
    Some(target)
}

fn peer_target(value: &Value, parameters: &Value) -> Option<RoutingTargetBinding> {
    Some(RoutingTargetBinding {
        model_id: value
            .as_str()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned),
        reasoning_effort: text(parameters, "reasoningEffort").map(str::to_owned),
        fast_mode: parameters["fastMode"].as_bool(),
        ..Default::default()
    })
    .filter(|target| target.model_id.is_some())
}

pub fn new_bot_defaults(home: &Path) -> Option<peer_protocol::model_routing::NewBotDefaults> {
    serde_json::from_value(
        read_settings_model_routing(home)?
            .get("newBotDefaults")?
            .clone(),
    )
    .ok()
}

pub fn new_bot_binding(
    home: &Path,
    defaults: &peer_protocol::model_routing::NewBotDefaults,
    policy: Option<&Value>,
    external: bool,
) -> Option<RuntimeBinding> {
    for target in defaults
        .primary_target
        .iter()
        .chain(&defaults.fallback_targets)
    {
        if target.runtime_id() == PEER_ROUTING_RUNTIME {
            if let Some(c) = native_candidate(home, "project_agent", policy, target, false) {
                return Some(RuntimeBinding {
                    kind: RuntimeKind::Peer,
                    instance_id: Some("peer-builtin".into()),
                    model: Some(format!("{}::{}", c.entry.provider_id, c.entry.model_id)),
                    effort: target.reasoning_effort.clone(),
                    fast_mode: target.fast_mode,
                    ..Default::default()
                });
            }
        } else if external
            && let Some(RoutedRoleTarget::External { binding, .. }) =
                external_candidate(home, "project_agent", policy, target, false)
        {
            return Some(binding);
        }
    }
    None
}

pub fn background_candidate(
    home: &Path,
    role: &str,
    policy: Option<&Value>,
    binding: &RuntimeBinding,
) -> Option<ExecSelection> {
    if !matches!(
        role,
        "memory_curator" | "objective_probe" | "compactor" | "visual_verifier"
    ) || binding.kind != RuntimeKind::Peer
        || binding.model.is_none()
        || role_model_setting(role, policy, read_settings_model_routing(home).as_ref()).is_some()
    {
        return None;
    }
    let current = resolve_harness_model(home, "project_agent", policy, binding).ok()?;
    let target = RoutingTargetBinding {
        model_id: Some(current.entry.entry_id.unwrap_or(current.entry.provider_id)),
        reasoning_effort: binding.effort.clone(),
        ..Default::default()
    };
    native_candidate(home, role, policy, &target, role == "visual_verifier")
}
fn configured_route(home: &Path, role: &str, policy: Option<&Value>) -> Option<Route> {
    let routing = read_settings_model_routing(home);
    let setting = role_model_setting(role, policy, routing.as_ref());
    let tier = match setting {
        Some(setting) if setting["mode"] == "fixed" => {
            let mut target = target(&setting["target"])?;
            apply_role_parameters(&mut target, setting);
            return Some(Route {
                targets: vec![target],
                vision: role == "visual_verifier",
                peer_default_fallback: false,
                prefer_different: false,
            });
        }
        Some(setting) if setting["mode"] == "tier" => text(setting, "tier"),
        Some(_) => return None,
        None => default_role_tier(role),
    }?;
    let routing = routing.as_ref()?;
    let binding = &routing["tiers"][tier];
    if binding["primaryTarget"].is_null() && binding["fallbackTargets"].is_null() {
        return None;
    }
    let mut targets: Vec<_> = target(&binding["primaryTarget"])
        .or_else(|| peer_target(&binding["primary"], binding))
        .into_iter()
        .collect();
    if let Some(fallbacks) = binding["fallbackTargets"].as_array() {
        targets.extend(fallbacks.iter().filter_map(target));
    } else if let Some(fallbacks) = binding["fallbacks"].as_array() {
        targets.extend(fallbacks.iter().filter_map(|id| peer_target(id, binding)));
    }
    if let Some(setting) = setting {
        for target in &mut targets {
            apply_role_parameters(target, setting);
        }
    }
    Some(Route {
        peer_default_fallback: background(role)
            && targets
                .first()
                .is_some_and(|target| target.runtime_id() != PEER_ROUTING_RUNTIME),
        targets,
        vision: role == "visual_verifier" || tier == "vision",
        prefer_different: role == "verifier" && routing["verifierPreferDifferentFamily"] != false,
    })
}

fn apply_role_parameters(target: &mut RoutingTargetBinding, setting: &Value) {
    if let Some(value) = setting.get("reasoningEffort") {
        target.reasoning_effort = value.as_str().map(str::to_owned);
    }
    if let Some(fast) = setting["fastMode"].as_bool() {
        target.fast_mode = Some(fast);
    }
}

pub fn scope_allows(policy: Option<&Value>, id: &str, family: &str, local: bool) -> bool {
    let Some(scope) = policy.and_then(|policy| policy.get("scope")) else {
        return true;
    };
    [("modelProviderIds", id), ("families", family)]
        .into_iter()
        .all(|(key, value)| {
            scope[key].as_array().is_none_or(|values| {
                values.is_empty()
                    || values.iter().any(|entry| {
                        entry.as_str().is_some_and(|entry| {
                            if key == "families" {
                                entry.eq_ignore_ascii_case(value)
                            } else {
                                entry == value
                            }
                        })
                    })
            })
        })
        && (scope["localOnly"] != true || local)
}

fn native_candidate(
    home: &Path,
    role: &str,
    policy: Option<&Value>,
    target: &RoutingTargetBinding,
    vision: bool,
) -> Option<ExecSelection> {
    let state = load_catalog_state(home).ok()?;
    let id = target.model_id.as_deref()?;
    let entry = state.catalog.into_iter().find(|entry| {
        entry.available && (entry.entry_id.as_deref() == Some(id) || entry.provider_id == id)
    })?;
    let row = row_for_entry(&entry, &state.flat);
    let family = family_for_entry(&entry, row);
    if !scope_allows(
        policy,
        id,
        &family,
        row.is_some_and(|row| row["local"] == true),
    ) || (vision && !row.is_some_and(|row| row["supportsVision"] == true))
        || (matches!(
            role,
            "project_agent" | "session_worker" | "explorer" | "verifier" | "objective_probe"
        ) && !entry.supports_tools)
        || (role == "memory_curator" && row.is_some_and(|row| row["supportsStructured"] == false))
        || target
            .reasoning_effort
            .as_ref()
            .is_some_and(|effort| !entry.supported_reasoning_efforts.contains(effort))
    {
        return None;
    }
    let effort = target
        .reasoning_effort
        .as_ref()
        .unwrap_or(&entry.default_reasoning_effort)
        .clone();
    Some(finish_selection(
        entry,
        row,
        &effort,
        target.fast_mode == Some(true)
            && row.is_some_and(crate::model_config::supports_fast_channel),
    ))
}

fn peer_default(
    home: &Path,
    role: &str,
    policy: Option<&Value>,
    vision: bool,
) -> Option<ExecSelection> {
    let state = load_catalog_state(home).ok()?;
    let ids = state
        .catalog
        .iter()
        .map(|entry| entry.entry_id.as_ref().unwrap_or(&entry.provider_id));
    state.preferred.iter().chain(ids).find_map(|id| {
        native_candidate(
            home,
            role,
            policy,
            &RoutingTargetBinding {
                model_id: Some(id.clone()),
                ..Default::default()
            },
            vision,
        )
    })
}

fn external_candidate(
    home: &Path,
    role: &str,
    policy: Option<&Value>,
    target: &RoutingTargetBinding,
    vision: bool,
) -> Option<RoutedRoleTarget> {
    let store = RuntimeInstanceStore::new(home);
    let snapshot = store.list().ok()?;
    let runtime_id = target.runtime_id();
    let alias = match runtime_id {
        "local:codex" => Some("codex"),
        "local:claude" => Some("claude_code"),
        _ => runtime_id.strip_prefix("acp:"),
    };
    let preset = alias.and_then(ManifestCatalog::get).map(preset);
    let id = preset
        .as_ref()
        .map_or(runtime_id, |row| row.settings.instance_id.as_str());
    let instance = snapshot
        .instances
        .iter()
        .find(|row| row.settings.instance_id == id)
        .cloned()?;
    if !instance.settings.enabled {
        return None;
    }
    let frozen = FrozenRuntimeInstance {
        revision: snapshot.revision,
        instance,
    };
    if frozen.kind() == RuntimeKind::Peer {
        return None;
    }
    let manifest = frozen.manifest();
    if (role == "project_agent" && !manifest.capabilities.direct_chat)
        || (role != "project_agent" && !manifest.capabilities.worker_episode)
    {
        return None;
    }
    let family = match frozen.kind() {
        RuntimeKind::Codex => "openai",
        RuntimeKind::ClaudeCode => "anthropic",
        _ => manifest.id.as_str(),
    };
    let model = target
        .model_id
        .as_deref()
        .filter(|model| *model != "default");
    if !scope_allows(
        policy,
        &format!("{id}::{}", model.unwrap_or("default")),
        family,
        false,
    ) {
        return None;
    }
    let mut binding = RuntimeBinding {
        kind: frozen.kind(),
        instance_id: Some(id.to_owned()),
        acp_product_id: (manifest.transport == RuntimeTransport::AcpStdio)
            .then(|| manifest.id.clone()),
        model: model.map(str::to_owned),
        effort: target.reasoning_effort.clone(),
        ..Default::default()
    };
    binding.validate().ok()?;
    let probe_instance = frozen.clone();
    let (probe, failure) = std::thread::Builder::new()
        .name("peer-routing-probe".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .ok()?;
            Some(runtime.block_on(RuntimeCatalog::probe_configured(&probe_instance)))
        })
        .ok()?
        .join()
        .ok()??;
    if !probe.admitted || failure.is_some() {
        return None;
    }
    let capabilities = probe.observed.capabilities.as_ref()?;
    let descriptor =
        model.and_then(|model| probe.routing_models.iter().find(|row| row.id == model));
    if model.is_some_and(|model| !capabilities.models.iter().any(|id| id == model))
        || (vision && !descriptor.is_some_and(|row| row.supports_vision))
        || binding.effort.as_ref().is_some_and(|effort| {
            !descriptor
                .map_or(&capabilities.efforts, |row| &row.reasoning_effort_levels)
                .contains(effort)
        })
    {
        return None;
    }
    binding.fast_mode = target
        .fast_mode
        .map(|fast| fast && descriptor.is_some_and(|m| m.supports_fast_mode));
    Some(RoutedRoleTarget::External {
        binding,
        family: family.to_owned(),
        instance: frozen,
    })
}

fn resolve(
    home: &Path,
    role: &str,
    policy: Option<&Value>,
    external: bool,
    worker: Option<&Value>,
) -> Result<Option<RoutedRoleTarget>, ExecSelectionError> {
    let Some(route) = configured_route(home, role, policy) else {
        return Ok(None);
    };
    let mut seen = HashSet::new();
    let mut same = None;
    for target in &route.targets {
        if !seen.insert((
            target.runtime_id(),
            &target.model_id,
            &target.reasoning_effort,
            target.fast_mode,
        )) {
            continue;
        }
        let candidate = if target.runtime_id() == PEER_ROUTING_RUNTIME {
            native_candidate(home, role, policy, target, route.vision).map(RoutedRoleTarget::Peer)
        } else if external && !background(role) {
            external_candidate(home, role, policy, target, route.vision)
        } else {
            None
        };
        let Some(candidate) = candidate else {
            continue;
        };
        let same_source = route.prefer_different
            && worker.is_some_and(|worker| {
                let (runtime, family) = match &candidate {
                    RoutedRoleTarget::Peer(model) => {
                        (PEER_ROUTING_RUNTIME, model.selection["family"].as_str())
                    }
                    RoutedRoleTarget::External {
                        binding, family, ..
                    } => (
                        binding.instance_id.as_deref().unwrap_or_default(),
                        Some(family.as_str()),
                    ),
                };
                runtime == worker["runtimeId"].as_str().unwrap_or(PEER_ROUTING_RUNTIME)
                    && family == worker["family"].as_str()
            });
        if !same_source {
            return Ok(Some(candidate));
        }
        if same.is_none() {
            same = Some(candidate);
        }
    }
    if same.is_some() {
        return Ok(same);
    }
    if route.peer_default_fallback
        && let Some(model) = peer_default(home, role, policy, route.vision)
    {
        return Ok(Some(RoutedRoleTarget::Peer(model)));
    }
    if !external
        && !background(role)
        && route
            .targets
            .iter()
            .any(|target| target.runtime_id() != PEER_ROUTING_RUNTIME)
    {
        // A legacy native caller still uses the stored compatibility projection.
        return Ok(None);
    }
    Err(error(
        "role_target_unavailable",
        "No configured engine and model meets the role requirements",
    ))
}

/// Apply at an unlocked conversation or a new dispatch; the result still needs
/// the normal runtime admission and per-attempt permission checks.
pub fn resolve_role_target(
    home: &Path,
    role: &str,
    policy: Option<&Value>,
    worker: Option<&Value>,
) -> Result<Option<RoutedRoleTarget>, ExecSelectionError> {
    resolve(home, role, policy, true, worker)
}

/// The routed worker must fit the existing isolation and permission envelope.
pub fn resolve_worker_role_target(
    home: &Path,
    role: &str,
    policy: Option<&Value>,
    _read_only: bool,
    _worktree: bool,
) -> Result<Option<RoutedRoleTarget>, ExecSelectionError> {
    resolve(home, role, policy, true, None)
}

pub(super) fn resolve_native_role_target(
    home: &Path,
    role: &str,
    policy: Option<&Value>,
) -> Result<Option<ExecSelection>, ExecSelectionError> {
    match resolve(home, role, policy, false, None)? {
        Some(RoutedRoleTarget::Peer(model)) => Ok(Some(model)),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture(routing: Value) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("settings.json"),
            json!({"modelRouting": routing}).to_string(),
        )
        .unwrap();
        std::fs::write(dir.path().join("llm-providers.json"), json!([
            {"id":"peer-main","groupId":"main","provider":"openai","model":"gpt-main","apiKeyConfigured":true,"isDefault":true,"supportsVision":true},
            {"id":"peer-second","groupId":"second","provider":"anthropic","model":"claude-secondary","apiKeyConfigured":true,"supportsVision":false},
        ]).to_string()).unwrap();
        dir
    }

    #[test]
    fn unavailable_external_primary_recovers_to_the_next_peer_target() {
        let dir = fixture(json!({"tiers":{"strong":{
            "primaryTarget":{"runtimeId":"missing-engine","modelId":"gpt-5.4","reasoningEffort":"xhigh"},
            "fallbackTargets":[{"modelId":"peer-second"},{"modelId":"peer-main"}]
        }}}));
        let result = resolve_role_target(dir.path(), "session_worker", None, None)
            .unwrap()
            .unwrap();
        let RoutedRoleTarget::Peer(model) = result else {
            panic!("expected Peer fallback")
        };
        assert_eq!(model.selection["modelProviderId"], "peer-second");
        let worker = json!({"runtimeId":"local:peer","family":"anthropic"});
        let result = resolve_role_target(dir.path(), "verifier", None, Some(&worker))
            .unwrap()
            .unwrap();
        let RoutedRoleTarget::Peer(model) = result else {
            panic!("expected a different Peer family")
        };
        assert_eq!(model.selection["modelProviderId"], "peer-main");
    }

    #[test]
    fn background_role_uses_the_peer_default_when_it_has_no_eligible_peer_backup() {
        let dir = fixture(json!({"tiers":{"economy":{
            "primaryTarget":{"runtimeId":"missing-engine","modelId":"default"},
            "fallbackTargets":[{"runtimeId":"another-engine","modelId":"default"}]
        }}}));
        let model =
            resolve_role_model(dir.path(), "compactor", None, None, None, None, false).unwrap();
        assert_eq!(model.selection["modelProviderId"], "peer-main");
    }

    #[test]
    fn vision_tier_skips_text_targets() {
        let dir = fixture(json!({"tiers":{"vision":{
            "primaryTarget":{"modelId":"peer-second"},
            "fallbackTargets":[{"modelId":"peer-main"}]
        }}}));
        let result = resolve_role_target(dir.path(), "visual_verifier", None, None)
            .unwrap()
            .unwrap();
        let RoutedRoleTarget::Peer(model) = result else {
            panic!("expected a vision model")
        };
        assert_eq!(model.selection["modelProviderId"], "peer-main");
    }
}

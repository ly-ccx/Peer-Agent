//! Read-only original CLI catalog. No Helper, secret unsealing or task admission.
use crate::{model::ModelError, model_config};
use peer_protocol::ModelCatalogEntry;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};
pub(crate) mod environment;
mod exec;
mod routing;
pub use routing::{
    RoutedRoleTarget, background_candidate, new_bot_binding, new_bot_defaults, resolve_role_target,
    resolve_worker_role_target, scope_allows,
};
mod session;
pub use exec::{
    ExecSelection, ExecSelectionError, ExecSelectionErrorKind, has_role_model_config,
    resolve_catalog, resolve_desktop_model, resolve_exact_session_model, resolve_exec,
    resolve_harness_model, resolve_role_model,
};
pub use session::{
    ContextOption, ContextOptions, ContextSelection, SessionModelMetadata, session_models,
};
pub(crate) fn trim(s: &str) -> &str {
    // ECMAScript String.trim, including BOM and excluding NEL.
    s.trim_matches(|c: char| c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}'))
}
fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v[key].as_str().map(trim).filter(|s| !s.is_empty())
}
fn group(v: &Value) -> Option<&str> {
    text(v, "groupId").or_else(|| text(v, "id"))
}
pub fn load(home: Option<&Path>) -> Result<Vec<ModelCatalogEntry>, ModelError> {
    if let Some(env) = environment::Environment::read()? {
        return Ok(vec![env.entry()]);
    }
    let Some(home) = home else { return Ok(vec![]) };
    let file = home.join("llm-providers.json");
    if !file
        .try_exists()
        .map_err(|_| ModelError::new("model_config_unavailable"))?
    {
        return Ok(vec![]);
    }
    project(&model_config::read(&file)?)
}
fn rows(value: &Value) -> Result<Vec<Value>, ModelError> {
    if value.is_object() && value.get("version").is_some_and(|v| v != 2) {
        return Err(ModelError::new("model_config_version_unsupported"));
    }
    if let Some(rows) = value.as_array().or_else(|| value["providers"].as_array()) {
        return Ok(rows.clone());
    }
    let mut channels = BTreeMap::new();
    for channel in value["channels"]
        .as_array()
        .ok_or(ModelError::new("model_config_invalid"))?
    {
        if crate::model_config::check_retired_model(channel).is_err() {
            continue;
        }
        if let Some(id) = group(channel) {
            let mut c = channel.clone();
            c["id"] = json!(id);
            c["groupId"] = json!(id);
            channels.insert(id.to_owned(), c);
        }
    }
    let mut rows = vec![];
    for model in value["models"]
        .as_array()
        .ok_or(ModelError::new("model_config_invalid"))?
    {
        if let Some(id) = group(model)
            && let Some(channel) = channels.get(id)
        {
            let mut row = channel.clone();
            let fields = row
                .as_object_mut()
                .ok_or(ModelError::new("model_config_invalid"))?;
            // Old writers sometimes leaked model-level declarations onto channels.
            fields.remove("reasoningEffortValues");
            fields.extend(
                model
                    .as_object()
                    .ok_or(ModelError::new("model_config_invalid"))?
                    .clone(),
            );
            if row["id"].is_null() {
                row["id"] = json!(id);
            }
            row["groupId"] = json!(id);
            rows.push(row);
        }
    }
    Ok(rows)
}

fn safe_effort_token(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value
            .as_bytes()
            .first()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

fn declared_effort_levels(value: &Value) -> Option<Vec<String>> {
    const KNOWN: [&str; 9] = [
        "off", "none", "minimal", "low", "medium", "default", "high", "xhigh", "max",
    ];
    let declared = value.as_array()?;
    let mut levels = Vec::new();
    for raw in declared.iter().filter_map(Value::as_str) {
        let trimmed = trim(raw);
        if trimmed.is_empty() {
            continue;
        }
        let canonical = KNOWN
            .into_iter()
            .find(|level| trimmed.eq_ignore_ascii_case(level))
            .unwrap_or(trimmed);
        if safe_effort_token(canonical) && !levels.iter().any(|level| level == canonical) {
            levels.push(canonical.to_owned());
        }
    }
    (!levels.is_empty()).then(|| peer_protocol::model_routing::sort_reasoning_efforts(levels))
}

pub(crate) fn project(value: &Value) -> Result<Vec<ModelCatalogEntry>, ModelError> {
    let mut out = vec![];
    for mut row in rows(value)? {
        if !row.is_object() {
            return Err(ModelError::new("model_config_invalid"));
        }
        if crate::model_config::check_retired_model(&row).is_err() {
            continue;
        }
        model_config::project_native_efforts(&mut row);
        let Some(model) = text(&row, "model") else {
            continue;
        };
        let Some(id) = group(&row) else { continue };
        let ready = match text(&row, "authMethod").unwrap_or("api_key") {
            "oauth_chatgpt" | "oauth_grok" => row["oauthConfigured"] == true,
            "api_key" => {
                row["apiKeyConfigured"] == true
                    || crate::model_config::catalog_data::is_local_no_auth_channel(
                        text(&row, "channelId")
                            .or_else(|| text(&row, "provider"))
                            .unwrap_or_default(),
                        text(&row, "baseUrl"),
                    )
            }
            _ => false,
        };
        if row["enabled"] == false || !ready {
            continue;
        }
        let levels = declared_effort_levels(&row["reasoningEffortValues"])
            .or_else(|| declared_effort_levels(&row["reasoningEffortLevels"]))
            .unwrap_or_else(|| ["off", "low", "default", "high"].map(str::to_owned).into());
        let preferred =
            text(&row, "reasoningDefaultEffort").filter(|s| levels.iter().any(|v| v == s));
        let effort = preferred
            .or_else(|| {
                ["high", "default", "medium", "low"]
                    .into_iter()
                    .find(|s| levels.iter().any(|v| v == s))
            })
            .unwrap_or(&levels[0])
            .to_owned();
        out.push(ModelCatalogEntry {
            supports_fast_mode: model_config::supports_fast_channel(&row),
            provider_id: id.into(),
            model_id: model.into(),
            entry_id: text(&row, "id").map(str::to_owned),
            display_name: format!(
                "{} · {}",
                text(&row, "modelLabel").unwrap_or(model),
                text(&row, "name").unwrap_or(model)
            ),
            context_window: row["contextWindow"]
                .as_f64()
                .filter(|n| n.is_finite() && *n > 0. && *n <= 9_007_199_254_740_991.)
                .map(|n| n.floor() as u64),
            supports_tools: true,
            supported_reasoning_efforts: levels,
            default_reasoning_effort: effort,
            available: true,
        });
    }
    Ok(out)
}

pub fn supports_fast_mode(home: &Path, provider_id: &str, model_id: &str) -> bool {
    let file = home.join("llm-providers.json");
    let Ok(true) = file.try_exists() else {
        return false;
    };
    let Ok(doc) = model_config::read(&file) else {
        return false;
    };
    let Ok(flat) = rows(&doc) else {
        return false;
    };
    flat.iter().any(|row| {
        let row_group = group(row);
        let row_id = text(row, "id");
        let row_model = text(row, "model");
        (row_group == Some(provider_id) || row_id == Some(provider_id))
            && row_model == Some(model_id)
            && model_config::supports_fast_channel(row)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalog_matches_the_actual_original_ts_entry_and_environment_catalog() {
        let data: Value = serde_json::from_str(include_str!(
            "../../../packages/protocol/contracts/native-cli/model-catalog.json"
        ))
        .unwrap();
        for case in data["cases"].as_array().unwrap() {
            let env = environment::Environment::from_lookup(|key| {
                case["env"][key].as_str().map(str::to_owned)
            })
            .unwrap();
            let actual = if let Some(env) = env {
                vec![env.entry()]
            } else if let Some(doc) = case.get("document") {
                project(doc).unwrap()
            } else {
                vec![]
            };
            assert_eq!(
                serde_json::to_value(actual).unwrap(),
                case["expected"]["catalog"],
                "{}",
                case["name"]
            );
        }
    }
}

use super::clip_utf8_bytes;
use crate::{ProjectError, provider::MountedTool, skill_packs::ordered_definitions};
use peer_runtime::{
    conversation_host::DirectTurnToolExecutor, model::NativeModel, providers::RuntimeProjection,
};
use serde_json::Value;

pub(super) const ACTIVATE_MOUNTS: &str = "local.delegation.activate_mounted_tools";
pub(super) const FIXED_TOOL_LIMIT: usize = 96 * 1024;
pub(super) const MOUNTED_TOOL_LIMIT: usize = 24 * 1024;

fn alias(definition: &Value) -> Option<&str> {
    definition["function"]["name"].as_str()
}

pub(super) fn catalog(
    model: &NativeModel,
    inventory: &[Value],
) -> Result<Vec<MountedTool>, ProjectError> {
    inventory
        .iter()
        .filter_map(|definition| {
            let alias = alias(definition)?;
            let size = model.tool_definition_bytes(std::slice::from_ref(definition));
            Some(
                size.map_err(|err| ProjectError::code(err.code))
                    .map(|size| MountedTool {
                        alias: alias.to_owned(),
                        description: clip_utf8_bytes(
                            definition["function"]["description"]
                                .as_str()
                                .unwrap_or_default(),
                            160,
                        )
                        .to_owned(),
                        fits: size <= MOUNTED_TOOL_LIMIT,
                    }),
            )
        })
        .collect()
}

pub(super) fn mounted_definitions(projection: &RuntimeProjection) -> Vec<Value> {
    projection
        .definitions()
        .as_array()
        .into_iter()
        .flatten()
        .filter(|definition| {
            alias(definition)
                .and_then(|name| projection.capability(name))
                .is_some_and(|id| id.starts_with("local.skill.") || id.starts_with("local.mcp."))
        })
        .cloned()
        .collect()
}

pub(super) fn reproject(
    direct: &mut DirectTurnToolExecutor<'_>,
    model: &NativeModel,
    base: &[String],
    inventory: &[Value],
    requested: &[String],
) -> Result<Value, ProjectError> {
    let mut candidates = Vec::new();
    let requested_defs: Vec<_> = requested
        .iter()
        .filter_map(|name| {
            inventory
                .iter()
                .find(|definition| alias(definition) == Some(name))
        })
        .cloned()
        .collect();
    for definition in requested_defs.iter().chain(inventory) {
        if candidates
            .iter()
            .any(|candidate| alias(candidate) == alias(definition))
        {
            continue;
        }
        candidates.push(definition.clone());
        if model
            .tool_definition_bytes(&candidates)
            .map_err(|error| ProjectError::code(error.code))?
            > MOUNTED_TOOL_LIMIT
        {
            candidates.pop();
        }
    }
    let names: Vec<_> = candidates
        .iter()
        .filter_map(alias)
        .map(str::to_owned)
        .collect();
    direct.reproject(base, Some(&names))?;
    let definitions = ordered_definitions(direct.projection(), base);
    let fixed: Vec<_> = definitions
        .as_array()
        .into_iter()
        .flatten()
        .filter(|definition| !names.iter().any(|name| alias(definition) == Some(name)))
        .cloned()
        .collect();
    if model
        .tool_definition_bytes(&fixed)
        .map_err(|error| ProjectError::code(error.code))?
        > FIXED_TOOL_LIMIT
    {
        return Err(ProjectError::code("project_tool_definition_capacity"));
    }
    Ok(definitions)
}

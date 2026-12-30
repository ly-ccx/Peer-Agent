//! An unambiguous MCP envelope gets the normal non-read MCP policy.
//! Never pass through a second top-level action or grant Peer Control here.
use super::{AcpClass, LocationScope, inspect_location_with_roots};
use serde_json::Value;
use std::path::Path;

const INVALID: &str = "invalid_mcp_request";
const PROTECTED: &str = "protected_tool_target_denied";

fn identifier(field: &Value) -> Result<&str, &'static str> {
    let name = field
        .as_str()
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 128
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        })
        .ok_or(INVALID)?;
    if crate::manifest::contains_secret(name)
        || crate::manifest::contains_high_confidence_secret(name)
    {
        return Err("protected_payload_denied");
    }
    if name
        .to_ascii_lowercase()
        .replace(['-', '.'], "_")
        .contains("peer_control")
    {
        return Err(INVALID);
    }
    Ok(name)
}

pub(super) fn classify(workspace: &Path, tool: &Value) -> Result<bool, &'static str> {
    let raw = &tool["rawInput"];
    if tool["kind"] != "execute"
        || !(raw.get("serverName").is_some()
            || raw.get("toolName").is_some() && raw.get("arguments").is_some()
            || ["title", "name"]
                .iter()
                .any(|k| tool[*k] == "call_mcp_tool"))
    {
        return Ok(false);
    }
    let server = identifier(&raw["serverName"])?;
    let method = identifier(&raw["toolName"])?;
    let arguments = &raw["arguments"];
    if !arguments.is_object()
        || raw.as_object().is_none_or(|v| v.len() != 3)
        || super::super::safe_id(&tool["toolCallId"]).is_none()
        || !tool.as_object().is_some_and(|fields| {
            fields.iter().all(|(k, v)| match k.as_str() {
                "toolCallId" | "kind" | "rawInput" => true,
                "status" => matches!(v.as_str(), Some("pending" | "in_progress")),
                "name" | "title" => {
                    v == "call_mcp_tool"
                        || v == method
                        || v.as_str()
                            .is_some_and(|label| label.split_once('/') == Some((server, method)))
                }
                "locations" | "content" => v.is_null() || v.as_array().is_some_and(Vec::is_empty),
                "rawOutput" => v.is_null(),
                _ => false,
            })
        })
    {
        return Err(INVALID);
    }
    let root = workspace.canonicalize().map_err(|_| PROTECTED)?;
    validate(&root, arguments, false)?;
    Ok(true)
}

// Keep the existing protected-path and credential boundaries even for
// parameters nested in the structured envelope. No raw parameters in errors.
fn validate(root: &Path, value: &Value, path: bool) -> Result<(), &'static str> {
    match value {
        Value::Object(fields) => {
            for (key, child) in fields {
                let key = key.to_ascii_lowercase().replace(['_', '-'], "");
                match key.as_str() {
                    "command" | "cmd" | "commandline" | "cwd" | "workingdirectory" | "argv"
                    | "servername" | "toolname" | "edits" | "diff" => return Err(INVALID),
                    "apikey" | "token" | "accesstoken" | "authorization" | "password"
                    | "cookie" | "secret" => return Err("protected_payload_denied"),
                    _ => {}
                }
                validate(
                    root,
                    child,
                    path || key.ends_with("path") || key.ends_with("file") || key == "directory",
                )?;
            }
        }
        Value::Array(items) => {
            for item in items {
                validate(root, item, path)?;
            }
        }
        Value::String(text) => {
            if crate::manifest::contains_secret(text)
                || crate::manifest::contains_high_confidence_secret(text)
            {
                return Err("protected_payload_denied");
            }
            if peer_policy::command_references_protected_path(text) {
                return Err(PROTECTED);
            }
            let file;
            let raw = if text
                .get(..5)
                .is_some_and(|s| s.eq_ignore_ascii_case("file:"))
            {
                file = reqwest::Url::parse(text)
                    .ok()
                    .and_then(|u| u.to_file_path().ok())
                    .ok_or(PROTECTED)?;
                file.to_str().ok_or(PROTECTED)?
            } else if path
                || text.starts_with(['/', '~'])
                || text.starts_with("./")
                || text.starts_with("../")
            {
                text
            } else {
                return Ok(());
            };
            if raw.starts_with('~')
                || inspect_location_with_roots(root, raw, &AcpClass::Mcp, false, None, &[])
                    != LocationScope::InWorkspace
            {
                return Err(PROTECTED);
            }
        }
        _ => {}
    }
    Ok(())
}

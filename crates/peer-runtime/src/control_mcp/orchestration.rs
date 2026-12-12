//! Only schemas with an installed host adapter can be selected for a turn.
use super::{ControlError, ControlTool};
use peer_protocol::orchestration::{safe_body, valid_operation};
use serde_json::{Value, json};

fn nonblank(value: &Value) -> bool {
    value.as_str().is_some_and(|s| !s.trim().is_empty())
}

fn matches_field(field: &Value, value: &Value) -> bool {
    match field["type"].as_str() {
        Some("integer") => value.as_u64().is_some_and(|n| {
            field["minimum"].as_u64().is_none_or(|min| n >= min)
                && field["maximum"].as_u64().is_none_or(|max| n <= max)
        }),
        Some("boolean") => value.is_boolean(),
        Some("object") => value.is_object(),
        Some("array") => value.is_array(),
        Some("string") => {
            nonblank(value) && field["enum"].as_array().is_none_or(|a| a.contains(value))
        }
        _ => false,
    }
}

pub fn installed() -> impl Iterator<Item = ControlTool> {
    ControlTool::ALL
        .into_iter()
        .filter(|tool| tool.orchestration_capability().is_some())
}
impl ControlTool {
    pub fn orchestration_capability(self) -> Option<&'static str> {
        Some(match self {
            Self::MatterCreate => "local.matter.matter_create",
            Self::MailInbox => "local.bus.mail_inbox",
            Self::MailReply => "local.bus.mail_reply",
            Self::ProjectSearch => "local.bus.project_search",
            Self::MatterAsk if self.mounted() => return super::gates::capability(self),
            _ if self.wire_name().starts_with("wait_") && self.mounted() => {
                return super::waits::capability(self);
            }
            _ if self.wire_name().starts_with("work") && self.mounted() => {
                return super::workbench::capability(self);
            }
            _ => return None,
        })
    }
    pub fn orchestration_schema(self) -> Value {
        let fields = match self {
            Self::MatterCreate => "!brief !operation_id",
            Self::MailInbox => "cursor limit",
            Self::MailReply => "!delivery_id !disposition !summary eta_ms !operation_id",
            Self::ProjectSearch => "!query cursor limit",
            Self::MatterAsk => "!matter_id !revision !context_md !questions !operation_id",
            Self::WorkerList => "matter_id cursor limit",
            Self::WorkerShow => "!run_id",
            Self::WorkerRead => "!run_id after_seq limit",
            Self::WorkerStart => "!matter_id !revision !spec_ref runtime_spec !operation_id",
            Self::WorkerStop | Self::WorkerAbandon => {
                "!run_id !expected_version !reason !operation_id"
            }
            Self::WorktreeList | Self::WorktreePs => "cursor limit",
            Self::WorktreeShow | Self::WorktreePorts => "!worktree_id",
            Self::WorktreeRefAdd => "!worktree_id !expected_version !kind !url !operation_id",
            Self::WorktreeRefRm => "!worktree_id !expected_version !normalized_key !operation_id",
            Self::WorktreeCleanupPreview => "worktree_id policy",
            Self::WorktreeCleanupRun => {
                "worktree_id policy !preview_id expected_version !operation_id"
            }
            Self::WaitList => "matter_id status cursor limit",
            Self::WaitShow => "!wait_id",
            Self::WaitCancel => "!wait_id !expected_version !operation_id",
            Self::WaitCreate => {
                "!kind !filter_json matter_id conversation_id once deadline_at revision !operation_id"
            }
            _ => return Value::Null,
        };
        let mut required = vec![];
        let mut properties = json!({});
        for field in fields.split_whitespace() {
            let k = field.trim_start_matches('!');
            if field.starts_with('!') {
                required.push(k);
            }
            properties[k] = match k {
                "brief" => {
                    json!({"type":"object","required":["title","goal","done_means"],"additionalProperties":false,"properties":{"title":{"type":"string"},"goal":{"type":"string"},"constraints":{"type":"array","items":{"type":"string"}},"done_means":{"type":"string"}}})
                }
                "disposition" => {
                    json!({"type":"string","enum":["accepted_immediate","yielding_with_eta","busy_cannot_yield","answered","declined_policy"]})
                }
                "limit" => json!({"type":"integer","minimum":1,"maximum":100}),
                "after_seq" | "eta_ms" | "revision" | "expected_version" => {
                    json!({"type":"integer","minimum":0})
                }
                "once" => json!({"type":"boolean"}),
                "filter_json" | "runtime_spec" => json!({"type":"object"}),
                "questions" => super::gates::questions_schema(),
                _ => json!({"type":"string","minLength":1}),
            }
        }
        json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
    }
    pub fn validate_orchestration(self, input: &Value) -> Result<(), ControlError> {
        let bad = ControlError::InvalidArguments;
        if self.orchestration_capability().is_none() {
            return Err(ControlError::UnsupportedMethod);
        }
        let schema = self.orchestration_schema();
        let obj = input.as_object().ok_or(bad)?;
        if !safe_body(input)
            || schema["required"]
                .as_array()
                .unwrap()
                .iter()
                .any(|k| !obj.contains_key(k.as_str().unwrap()))
        {
            return Err(bad);
        }
        for (k, v) in obj {
            let field = schema["properties"].get(k).ok_or(bad)?;
            let ok = match k.as_str() {
                "operation_id" => v.as_str().is_some_and(valid_operation),
                "limit" => v.as_u64().is_some_and(|n| (1..=100).contains(&n)),
                "eta_ms" => v.is_u64(),
                "revision" if self == Self::MatterAsk => v.as_u64().is_some_and(|r| r > 0),
                "questions" => v
                    .as_array()
                    .is_some_and(|q| (1..=8).contains(&q.len()) && q.iter().all(Value::is_object)),
                "brief" => v.as_object().is_some_and(|b| {
                    b.keys().all(|k| {
                        matches!(k.as_str(), "title" | "goal" | "constraints" | "done_means")
                    }) && ["title", "goal", "done_means"]
                        .iter()
                        .all(|k| nonblank(&v[k]))
                        && b.get("constraints").is_none_or(|items| {
                            items.as_array().is_some_and(|a| a.iter().all(nonblank))
                        })
                }),
                _ => matches_field(field, v),
            };
            if !ok {
                return Err(bad);
            }
        }
        Ok(())
    }
}

/// Client for a CLI launched by an already authenticated host. No redirects,
/// proxy, discovery, disk credentials, or transport fallback.
pub async fn request_managed(name: &str, arguments: Value) -> Result<Value, Value> {
    use peer_protocol::orchestration::failure;
    let denied = || failure("PERMISSION_DENIED");
    let endpoint = std::env::var("PEER_CONTROL_MCP_ENDPOINT").map_err(|_| denied())?;
    let token = std::env::var("PEER_CONTROL_MCP_TOKEN").map_err(|_| denied())?;
    if endpoint
        .strip_prefix("http://127.0.0.1:")
        .and_then(|s| s.strip_suffix("/mcp"))
        .and_then(|s| s.parse::<u16>().ok())
        .is_none()
        || token.is_empty()
    {
        return Err(denied());
    }
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|_| denied())?;
    let mut result = Value::Null;
    for frame in [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":name,"arguments":arguments}}),
    ] {
        let response = client
            .post(&endpoint)
            .bearer_auth(&token)
            .json(&frame)
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    failure("RPC_TIMEOUT")
                } else {
                    denied()
                }
            })?;
        if !response.status().is_success() {
            return Err(denied());
        }
        if frame.get("id").is_none() {
            continue;
        }
        result = response.json().await.map_err(|_| denied())?;
        if let Some(code) = result["error"]["message"].as_str() {
            return Err(match code {
                "INVALID_ARGUMENTS" => failure("INVALID_INPUT"),
                "UNSUPPORTED_METHOD" | "BUS_RATE_LIMITED" | "OUTCOME_UNKNOWN" => failure(code),
                _ => denied(),
            });
        }
    }
    let mut data = result["result"]["structuredContent"].take();
    if !data.is_object() {
        return Err(denied());
    }
    if data["ok"] == false || data["output"]["ok"] == false {
        return Err(failure(
            data["error"]
                .as_str()
                .or_else(|| data["output"]["code"].as_str())
                .unwrap_or("PERMISSION_DENIED"),
        ));
    }
    if let Some(op) = arguments
        .get("operation_id")
        .or_else(|| arguments.get("idempotency_key"))
    {
        data["operationId"] = op.clone()
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn schema_types_are_checked_without_string_coercion() {
        for (schema, valid, invalid) in [
            (
                json!({"type":"integer","minimum":1,"maximum":3}),
                json!([1, 2, 3]),
                json!([0, 4, -1, 1.1, "2", null]),
            ),
            (
                json!({"type":"boolean"}),
                json!([false, true]),
                json!([0, 1, "true"]),
            ),
            (json!({"type":"object"}), json!([{}]), json!([[], "{}"])),
            (json!({"type":"array"}), json!([[]]), json!([{}, "[]"])),
            (
                json!({"type":"string","enum":["a"," "]}),
                json!(["a"]),
                json!(["b", " ", 1]),
            ),
            (json!({}), json!([]), json!(["unknown"])),
        ] {
            for value in valid.as_array().unwrap() {
                assert!(matches_field(&schema, value));
            }
            for value in invalid.as_array().unwrap() {
                assert!(!matches_field(&schema, value));
            }
        }
    }

    #[test]
    fn matter_create_requires_nonblank_brief_fields_and_constraints() {
        let tool = ControlTool::MatterCreate;
        let mut args = json!({"operation_id":"op","brief":{"title":"Build","goal":"Compile","done_means":"Checks pass"}});
        assert_eq!(tool.validate_orchestration(&args), Ok(()));
        for field in ["title", "goal", "done_means"] {
            let mut bad = args.clone();
            bad["brief"][field] = " \t\n".into();
            assert_eq!(
                tool.validate_orchestration(&bad),
                Err(ControlError::InvalidArguments),
                "{field}"
            );
        }
        for constraints in [json!(null), json!("text"), json!(["a", 7]), json!([" "])] {
            args["brief"]["constraints"] = constraints;
            assert_eq!(
                tool.validate_orchestration(&args),
                Err(ControlError::InvalidArguments)
            );
        }
        for constraints in [json!([]), json!([" scoped "])] {
            args["brief"]["constraints"] = constraints;
            assert_eq!(tool.validate_orchestration(&args), Ok(()));
        }
    }
    #[test]
    fn catalog_tools_are_registered_and_only_installed_tools_mount() {
        let entries = peer_protocol::orchestration::CONTROL
            .iter()
            .filter_map(|d| d.mcp.map(|name| (name, d.availability)))
            .collect::<BTreeMap<_, _>>();
        for (name, status) in entries {
            let t = ControlTool::from_wire_name(name).unwrap();
            assert_eq!(
                t.mounted(),
                status == peer_protocol::orchestration::Availability::Available,
                "{name}"
            );
        }
        let mut count = 0;
        for t in ControlTool::ALL {
            if !t.mounted() {
                count += 1;
                assert!(t.orchestration_capability().is_none());
                assert_eq!(
                    t.validate_orchestration(&json!({})),
                    Err(ControlError::UnsupportedMethod)
                );
            }
        }
        assert_eq!(count, 0);
        assert!(ControlTool::MatterAsk.mounted());
        for t in installed() {
            assert!(t.mounted());
            let schema = t.orchestration_schema();
            assert_eq!(schema["type"], "object");
            assert_eq!(schema["additionalProperties"], false);
            assert!(schema["required"].is_array());
            assert!(
                t.validate_orchestration(&json!({"principal":"user"}))
                    .is_err()
            );
        }
    }
}

//! Decode external arguments into the limited requests Core can admit.
use super::{ControlError, MailScope, McpScopeSpec};
use peer_protocol::{
    bot_bus::{self, MailKind},
    browser::BrowserCapability,
    memory::{MemoryScopeKey, MemorySourceOrigin},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlTool {
    WorkspaceRead,
    MemoryRead,
    MemoryPropose,
    MatterUpdate,
    InterBotMail,
    BrowserUse,
    RoutineManage,
    MatterRead,
    MatterPost,
    MatterSubmit,
}

impl ControlTool {
    fn description(self) -> &'static str {
        match self {
            Self::WorkspaceRead => "Read a file within the current workspace.",
            Self::MemoryRead => "Search memory admitted for this run.",
            Self::MemoryPropose => "Submit an external memory candidate for review.",
            Self::MatterUpdate => {
                "Submit a progress update or candidate artifact link for this Matter."
            }
            Self::InterBotMail => "Request delivery through the Core Bot mailbox.",
            Self::BrowserUse => "Request an action through the Core browser permission host.",
            Self::RoutineManage => "Request an action through the Core routine permission host.",
            Self::MatterRead => "Read Matter lifecycle, events and artifact pointers for this run.",
            Self::MatterPost => "Post worker progress or a question on this Matter.",
            Self::MatterSubmit => "Submit this run. The host writes report.md and diff.json.",
        }
    }

    pub(super) fn definition(self, scope: &McpScopeSpec) -> Value {
        let scope_schema = || {
            let mut domains = vec!["project"];
            if scope.allow_global_memory {
                domains.push("global");
            }
            json!({"type":"string","enum":domains})
        };
        let (properties, required) = match self {
            Self::WorkspaceRead => (
                json!({"path":{"type":"string","maxLength":2048}}),
                json!(["path"]),
            ),
            Self::MemoryRead => (
                json!({"domain":scope_schema(),"query":{"type":"string","maxLength":2048}}),
                json!(["domain", "query"]),
            ),
            Self::MemoryPropose => (
                json!({"domain":scope_schema(),"candidate":{"type":"string","maxLength":8192}}),
                json!(["domain", "candidate"]),
            ),
            Self::MatterUpdate => (
                json!({"matter_id":{"type":"string","const":scope.matter_id},"summary":{"type":"string","maxLength":2048},"candidate_links":{"type":"array","maxItems":8,"items":{"type":"string","format":"uri"}}}),
                json!(["matter_id"]),
            ),
            Self::InterBotMail => (
                json!({"recipient_bot_id":{"type":"string"},"idempotency_key":{"type":"string","maxLength":128},"title":{"type":"string","maxLength":120},"summary":{"type":"string","maxLength":2048},"kind":{"type":"string","enum":["question","status","handoff"]}}),
                json!([
                    "recipient_bot_id",
                    "idempotency_key",
                    "title",
                    "summary",
                    "kind"
                ]),
            ),
            Self::BrowserUse | Self::RoutineManage => (
                json!({"operation":{"type":"string","maxLength":80},"arguments":{"type":"object"}}),
                json!(["operation"]),
            ),
            Self::MatterRead => (
                json!({"matter_id":{"type":"string"},"after_seq":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":200}}),
                json!([]),
            ),
            Self::MatterPost => (
                json!({"matter_id":{"type":"string"},"kind":{"type":"string","enum":["progress","question"]},"body":{"type":"string","maxLength":8192},"operation_id":{"type":"string","maxLength":160}}),
                json!(["kind", "body", "operation_id"]),
            ),
            Self::MatterSubmit => (
                json!({"matter_id":{"type":"string"},"short_summary":{"type":"string","maxLength":1000},"report_body":{"type":"string"},"operation_id":{"type":"string","maxLength":160}}),
                json!(["short_summary", "operation_id"]),
            ),
        };
        json!({
            "name": self, "description":self.description(),
            "inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false}
        })
    }
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExternalMemorySource {
    UntrustedExternalAgent { instance_id: String, run_id: String },
}

/// All fields carrying authority are constructed from the mounted scope.
#[derive(Debug)]
pub enum ControlCall {
    WorkspaceRead {
        path: String,
    },
    MemoryRead {
        scope: MemoryScopeKey,
        query: String,
    },
    MemoryProposal {
        scope: MemoryScopeKey,
        candidate: String,
        source: ExternalMemorySource,
    },
    MatterProgress {
        matter_id: String,
        summary: Option<String>,
        candidate_links: Vec<String>,
    },
    InterBotMail {
        recipient_bot_id: String,
        idempotency_key: String,
        title: String,
        summary: String,
        kind: MailKind,
        parent_delivery_id: Option<String>,
        source: MemorySourceOrigin,
    },
    BrowserUse {
        operation: String,
        arguments: Value,
    },
    RoutineManage {
        operation: String,
        arguments: Value,
    },
    MatterRead {
        matter_id: String,
        run_id: String,
        after_seq: i64,
        limit: u32,
    },
    MatterPost {
        matter_id: String,
        run_id: String,
        kind: String,
        body: String,
        operation_id: String,
    },
    MatterSubmit {
        matter_id: String,
        run_id: String,
        short_summary: String,
        report_body: Option<String>,
        operation_id: String,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum MemoryDomain {
    Project,
    Global,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkspaceRead {
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MemoryRead {
    domain: MemoryDomain,
    query: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MemoryProposal {
    domain: MemoryDomain,
    candidate: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MatterProgress {
    matter_id: String,
    summary: Option<String>,
    #[serde(default)]
    candidate_links: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mail {
    recipient_bot_id: String,
    idempotency_key: String,
    title: String,
    summary: String,
    kind: MailKind,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HostRequest {
    operation: String,
    #[serde(default = "empty_arguments")]
    arguments: Value,
}

pub(super) fn empty_arguments() -> Value {
    json!({})
}

fn decode<T: DeserializeOwned>(value: Value) -> Result<T, ControlError> {
    serde_json::from_value(value).map_err(|_| ControlError::InvalidArguments)
}

fn valid_text(s: &str, limit: usize) -> bool {
    !s.trim().is_empty() && s.len() <= limit && !s.contains('\0')
}

fn memory_scope(
    scope: &McpScopeSpec,
    domain: MemoryDomain,
) -> Result<MemoryScopeKey, ControlError> {
    match domain {
        MemoryDomain::Project => {
            MemoryScopeKey::project(&scope.workspace_id).map_err(|_| ControlError::ResourceDenied)
        }
        MemoryDomain::Global if scope.allow_global_memory => Ok(MemoryScopeKey::global()),
        MemoryDomain::Global => Err(ControlError::ResourceDenied),
    }
}

fn link_valid(link: &str) -> bool {
    link.len() <= 2048
        && reqwest::Url::parse(link).is_ok_and(|url| {
            matches!(url.scheme(), "https" | "http")
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && !url.query_pairs().any(|(name, _)| {
                    let name = name.to_ascii_lowercase();
                    name.contains("token")
                        || name.contains("secret")
                        || name.contains("signature")
                        || matches!(name.as_str(), "key" | "auth" | "password" | "code")
                })
        })
}

fn requests_authority(value: &Value) -> bool {
    match value {
        Value::Object(fields) => fields.iter().any(|(name, value)| {
            let normalized = name
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .collect::<String>()
                .to_ascii_lowercase();
            matches!(
                normalized.as_str(),
                "userapproved"
                    | "approved"
                    | "approval"
                    | "approvalreceipt"
                    | "permissiongrant"
                    | "permissiontier"
                    | "bypasspermissions"
                    | "vaultkey"
                    | "credentialkey"
                    | "grant"
                    | "allowalways"
                    | "allowonce"
                    | "targetid"
                    | "workspaceid"
                    | "matterid"
                    | "runid"
                    | "attemptid"
                    | "botid"
                    | "instanceid"
                    | "source"
                    | "soulpath"
                    | "memorypath"
                    | "filewrite"
            ) || requests_authority(value)
        }),
        Value::Array(values) => values.iter().any(requests_authority),
        _ => false,
    }
}

fn bound_matter(scope: &McpScopeSpec) -> Result<String, ControlError> {
    scope
        .matter_id
        .clone()
        .filter(|id| !id.is_empty())
        .ok_or(ControlError::ResourceDenied)
}

fn mail_call(
    scope: &McpScopeSpec,
    settings: &MailScope,
    input: Mail,
) -> Result<ControlCall, ControlError> {
    if input.recipient_bot_id == scope.bot_id {
        return Err(ControlError::MailLoop);
    }
    if !settings
        .allowed_recipients
        .contains(&input.recipient_bot_id)
    {
        return Err(ControlError::ResourceDenied);
    }
    let next_hop = settings
        .parent_delivery_id
        .as_ref()
        .map_or(0, |_| settings.hop_count.saturating_add(1));
    bot_bus::validate_hops(next_hop, settings.max_hops).map_err(|_| ControlError::MailLoop)?;
    let mut title = input.title;
    bot_bus::clean_title(&mut title).map_err(|_| ControlError::InvalidArguments)?;
    if input.kind == MailKind::Reply
        || !valid_text(&input.summary, 2048)
        || !bot_bus::valid_key(&input.idempotency_key)
    {
        return Err(ControlError::InvalidArguments);
    }
    Ok(ControlCall::InterBotMail {
        recipient_bot_id: input.recipient_bot_id,
        idempotency_key: input.idempotency_key,
        title,
        summary: input.summary,
        kind: input.kind,
        parent_delivery_id: settings.parent_delivery_id.clone(),
        source: MemorySourceOrigin::InterBotMail,
    })
}

pub(super) fn call(
    tool: ControlTool,
    scope: &McpScopeSpec,
    input: Value,
) -> Result<ControlCall, ControlError> {
    Ok(match tool {
        ControlTool::WorkspaceRead => {
            let req: WorkspaceRead = decode(input)?;
            if !valid_text(&req.path, 2048)
                || req.path.contains(['\\', ':'])
                || req
                    .path
                    .split('/')
                    .any(|part| part.is_empty() || part.starts_with('.'))
            {
                return Err(ControlError::ResourceDenied);
            }
            ControlCall::WorkspaceRead { path: req.path }
        }
        ControlTool::MemoryRead => {
            let req: MemoryRead = decode(input)?;
            if !valid_text(&req.query, 2048) {
                return Err(ControlError::InvalidArguments);
            }
            ControlCall::MemoryRead {
                scope: memory_scope(scope, req.domain)?,
                query: req.query,
            }
        }
        ControlTool::MemoryPropose => {
            let req: MemoryProposal = decode(input)?;
            if !valid_text(&req.candidate, 8192) {
                return Err(ControlError::InvalidArguments);
            }
            ControlCall::MemoryProposal {
                scope: memory_scope(scope, req.domain)?,
                candidate: req.candidate,
                source: ExternalMemorySource::UntrustedExternalAgent {
                    instance_id: scope.instance_id.clone(),
                    run_id: scope.run_id.clone(),
                },
            }
        }
        ControlTool::MatterUpdate => {
            let req: MatterProgress = decode(input)?;
            if scope.matter_id.as_deref() != Some(&req.matter_id) {
                return Err(ControlError::ResourceDenied);
            }
            if req.summary.as_ref().is_some_and(|s| !valid_text(s, 2048))
                || req.candidate_links.len() > 8
                || !req.candidate_links.iter().all(|s| link_valid(s))
                || (req.summary.is_none() && req.candidate_links.is_empty())
            {
                return Err(ControlError::InvalidArguments);
            }
            ControlCall::MatterProgress {
                matter_id: req.matter_id,
                summary: req.summary,
                candidate_links: req.candidate_links,
            }
        }
        ControlTool::InterBotMail => {
            let req = decode(input)?;
            mail_call(
                scope,
                scope.mail.as_ref().ok_or(ControlError::ResourceDenied)?,
                req,
            )?
        }
        ControlTool::MatterRead => {
            let matter_id = bound_matter(scope)?;
            ControlCall::MatterRead {
                matter_id,
                run_id: scope.run_id.clone(),
                after_seq: input["after_seq"].as_i64().unwrap_or(0),
                limit: input["limit"].as_u64().unwrap_or(50).clamp(1, 200) as u32,
            }
        }
        ControlTool::MatterPost => {
            let matter_id = bound_matter(scope)?;
            let kind = input["kind"].as_str().unwrap_or("");
            let body = input["body"].as_str().unwrap_or("");
            let operation_id = input["operation_id"].as_str().unwrap_or("");
            if !matches!(kind, "progress" | "question")
                || !valid_text(body, 8192)
                || !valid_text(operation_id, 160)
            {
                return Err(ControlError::InvalidArguments);
            }
            ControlCall::MatterPost {
                matter_id,
                run_id: scope.run_id.clone(),
                kind: kind.to_owned(),
                body: body.to_owned(),
                operation_id: operation_id.to_owned(),
            }
        }
        ControlTool::MatterSubmit => {
            let matter_id = bound_matter(scope)?;
            let short_summary = input["short_summary"].as_str().unwrap_or("");
            let operation_id = input["operation_id"].as_str().unwrap_or("");
            if !valid_text(short_summary, 1000) || !valid_text(operation_id, 160) {
                return Err(ControlError::InvalidArguments);
            }
            ControlCall::MatterSubmit {
                matter_id,
                run_id: scope.run_id.clone(),
                short_summary: short_summary.to_owned(),
                report_body: input["report_body"].as_str().map(str::to_owned),
                operation_id: operation_id.to_owned(),
            }
        }
        ControlTool::BrowserUse | ControlTool::RoutineManage => {
            let req: HostRequest = decode(input)?;
            let operation_allowed = if tool == ControlTool::BrowserUse {
                BrowserCapability::from_id(&format!("local.browser.{}", req.operation)).is_some()
            } else {
                matches!(
                    req.operation.as_str(),
                    "list" | "create" | "update" | "toggle" | "delete" | "run_now"
                )
            };
            if !operation_allowed
                || !req.arguments.is_object()
                || requests_authority(&req.arguments)
            {
                return Err(ControlError::InvalidArguments);
            }
            if tool == ControlTool::BrowserUse {
                ControlCall::BrowserUse {
                    operation: req.operation,
                    arguments: req.arguments,
                }
            } else {
                ControlCall::RoutineManage {
                    operation: req.operation,
                    arguments: req.arguments,
                }
            }
        }
    })
}

#[cfg(test)]
mod host_binding {
    use super::{ControlCall, ControlError, ControlTool, call};
    use crate::control_mcp::McpScopeSpec;
    use peer_protocol::runtime_manifest::RuntimePermissionLevel;
    use serde_json::json;
    use std::collections::BTreeSet;

    fn scope() -> McpScopeSpec {
        McpScopeSpec {
            bot_id: "bot".into(),
            workspace_id: "workspace".into(),
            run_id: "run-host".into(),
            attempt_id: "attempt".into(),
            instance_id: "engine".into(),
            matter_id: Some("matter-host".into()),
            session_id: Some("session-host".into()),
            spec_path: Some("spec.md".into()),
            report_target_path: Some("runs/run-host/report.md".into()),
            allowed_tools: BTreeSet::from([
                ControlTool::MatterRead,
                ControlTool::MatterPost,
                ControlTool::MatterSubmit,
            ]),
            permission_tier: RuntimePermissionLevel::Ask,
            allow_global_memory: false,
            mail: None,
        }
    }

    #[test]
    fn matter_tools_force_the_host_bound_ids() {
        let scope = scope();
        let rebound = call(
            ControlTool::MatterPost,
            &scope,
            json!({"matter_id":"other","kind":"progress","body":"Working.","operation_id":"op-1"}),
        )
        .unwrap();
        assert!(matches!(
            rebound,
            ControlCall::MatterPost { matter_id, run_id, .. }
                if matter_id == "matter-host" && run_id == "run-host"
        ));
        let posted = call(
            ControlTool::MatterPost,
            &scope,
            json!({"kind":"question","body":"Which file?","operation_id":"op-1"}),
        )
        .unwrap();
        match posted {
            ControlCall::MatterPost {
                matter_id,
                run_id,
                kind,
                ..
            } => {
                assert_eq!(matter_id, "matter-host");
                assert_eq!(run_id, "run-host");
                assert_eq!(kind, "question");
            }
            _ => panic!("unexpected matter call"),
        }
        assert!(matches!(
            call(
                ControlTool::MatterPost,
                &scope,
                json!({"kind":"revision_request","body":"Fix it.","operation_id":"op-2"}),
            ),
            Err(ControlError::InvalidArguments)
        ));
        let submitted = call(
            ControlTool::MatterSubmit,
            &scope,
            json!({"matter_id":"matter-host","short_summary":"Done.","operation_id":"op-3","report_body":"Report."}),
        )
        .unwrap();
        assert!(matches!(
            submitted,
            ControlCall::MatterSubmit { matter_id, run_id, .. }
                if matter_id == "matter-host" && run_id == "run-host"
        ));
    }
}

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
        Some("boolean") => {
            value.is_boolean() && field["enum"].as_array().is_none_or(|a| a.contains(value))
        }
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
            Self::GroupList => "local.group.list",
            Self::GroupRead => "local.group.read",
            Self::GroupCreate => "local.group.create",
            Self::GroupSend => "local.group.send",
            Self::BotRosterList => "local.bot.roster_list",
            Self::BotRosterUpsert => "local.bot.roster_upsert",
            Self::BotRosterRemove => "local.bot.roster_remove",
            Self::MatterCreate => "local.matter.matter_create",
            Self::MatterSpecWrite => "local.matter.matter_spec_write",
            Self::WorktreeHandoffResolve => "local.worktree.worktree_handoff_resolve",
            Self::HostLeaseRequest => "local.bus.host_lease_request",
            Self::HostLeaseRelease => "local.bus.host_lease_release",
            Self::HostLeaseStatus => "local.host.lease.status",
            Self::BusBroadcast => "local.bus.bus_broadcast",

            Self::MailSend => "local.bus.mail_send",
            Self::BusListBots => "local.bus.bus_list_bots",
            Self::MailInbox => "local.bus.mail_inbox",
            Self::MailReply => "local.bus.mail_reply",
            Self::ProjectSearch => "local.bus.project_search",
            Self::MatterCiteReply if self.mounted() => "local.matter.matter_cite_reply",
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
        peer_protocol::orchestration::tool_schema(self.wire_name())
    }
    pub fn validate_orchestration(self, input: &Value) -> Result<(), ControlError> {
        let bad = ControlError::InvalidArguments;
        if self.orchestration_capability().is_none() {
            return Err(ControlError::UnsupportedMethod);
        }
        if self.is_group() && !peer_protocol::orchestration::group::valid(self.wire_name(), input) {
            return Err(bad);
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
                "operation_id" | "idempotency_key" => v.as_str().is_some_and(valid_operation),
                "profile" | "id" => {
                    !obj.contains_key("runtime_spec")
                        && v.as_str()
                            .is_some_and(peer_protocol::subagent_roster::valid_id)
                }
                "limit" => v.as_u64().is_some_and(|n| (1..=100).contains(&n)),

                "text" if self == Self::WorkerSend => v
                    .as_str()
                    .is_some_and(peer_protocol::orchestration::valid_worker_send_text),
                "spec_body" => v.as_str().is_some_and(|s| nonblank(v) && s.len() <= 32768),
                "runtime_spec" => super::tools::decode_runtime_spec(input, k)?.is_some(),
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
        if matches!(self, Self::HostLeaseRequest | Self::HostLeaseStatus)
            && (input["resource"] == "local_port") != obj.contains_key("port")
            || self == Self::WorktreeHandoffResolve
                && (obj.contains_key("remote") && input["action"] != "publish_branch_for_pr"
                    || obj.contains_key("cleanup_worktree")
                        && input["action"] != "mark_already_landed")
        {
            return Err(bad);
        }
        if self == Self::WaitCreate {
            let variant =
                peer_protocol::orchestration::wait_variant(input["kind"].as_str().ok_or(bad)?);
            let filter = &variant["properties"]["filter_json"];
            let has = |s: &Value| {
                s["required"].as_array().is_none_or(|keys| {
                    keys.iter()
                        .all(|k| input["filter_json"].get(k.as_str().unwrap()).is_some())
                })
            };
            if obj.contains_key("matter_id") != obj.contains_key("revision")
                || !obj.contains_key(variant["required"][0].as_str().unwrap())
                || !has(filter)
                || filter.get("if").is_some_and(|condition| {
                    !has(if has(condition) {
                        &filter["then"]
                    } else {
                        &filter["else"]
                    })
                })
                || obj.get("once").is_some_and(|v| v != true)
                || input["kind"] == "timer_once"
                    && obj.get("filter_json").is_some_and(|v| v != &json!({}))
            {
                return Err(bad);
            }
        }
        if self == Self::MailReply
            && input["disposition"] == "yielding_with_eta"
            && !obj.contains_key("eta_ms")
        {
            return Err(bad);
        }
        Ok(())
    }
}

/// Client for a CLI launched by an already authenticated host. No redirects,
/// proxy, discovery, disk credentials, or transport fallback.
pub async fn request_managed(name: &str, arguments: Value) -> Result<Value, Value> {
    managed_transport(Some((name, arguments)), None).await
}
pub async fn managed_discovery(help: Option<&str>) -> Result<Value, Value> {
    managed_transport(None, help).await
}
#[cfg(unix)]
enum UnixFrameOutcome {
    Response { status: u16, body: bytes::Bytes },
    ConnectRefusedOrBlocked,
    Timeout,
    TransportError,
}

#[cfg(unix)]
async fn post_unix_socket_frame(
    socket_path: &std::path::Path,
    token: &str,
    frame: &Value,
    timeout_secs: u64,
) -> UnixFrameOutcome {
    use http::{Method, Request, header};
    use http_body_util::{BodyExt, Full};
    use hyper_util::rt::TokioIo;
    use std::time::Duration;

    let deadline = Duration::from_secs(timeout_secs);
    let stream = match tokio::time::timeout(
        Duration::from_secs(5),
        tokio::net::UnixStream::connect(socket_path),
    )
    .await
    {
        Ok(Ok(s)) => s,
        Ok(Err(err)) => {
            return match err.kind() {
                std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::NotFound => {
                    UnixFrameOutcome::ConnectRefusedOrBlocked
                }
                _ => UnixFrameOutcome::TransportError,
            };
        }
        Err(_) => return UnixFrameOutcome::Timeout,
    };

    let Ok(Ok((mut sender, conn))) = tokio::time::timeout(
        Duration::from_secs(5),
        hyper::client::conn::http1::handshake(TokioIo::new(stream)),
    )
    .await
    else {
        return UnixFrameOutcome::TransportError;
    };
    let conn_task = tokio::spawn(async move {
        let _ = conn.await;
    });
    let payload = bytes::Bytes::from(frame.to_string());
    let Ok(req) = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Full::new(payload))
    else {
        conn_task.abort();
        return UnixFrameOutcome::TransportError;
    };
    let outcome = match tokio::time::timeout(deadline, async {
        let resp = sender.send_request(req).await.ok()?;
        let status = resp.status().as_u16();
        let body = resp.into_body().collect().await.ok()?.to_bytes();
        Some((status, body))
    })
    .await
    {
        Ok(Some((status, body))) => UnixFrameOutcome::Response { status, body },
        Ok(None) => UnixFrameOutcome::TransportError,
        Err(_) => UnixFrameOutcome::Timeout,
    };
    conn_task.abort();
    outcome
}

#[cfg(unix)]
async fn post_unix_spool_frame(
    socket_path: &std::path::Path,
    token: &str,
    frame: &Value,
    timeout_secs: u64,
) -> UnixFrameOutcome {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    use std::time::{Duration, Instant};

    let Some(dir) = socket_path.parent() else {
        return UnixFrameOutcome::ConnectRefusedOrBlocked;
    };
    if !dir.join(".auth").is_file() {
        return UnixFrameOutcome::ConnectRefusedOrBlocked;
    }
    let stem = uuid::Uuid::new_v4().simple().to_string();
    let tmp_path = dir.join(format!("{stem}.tmp"));
    let req_path = dir.join(format!("{stem}.req"));
    let res_path = dir.join(format!("{stem}.res"));
    let envelope = json!({ "token": token, "body": frame }).to_string();
    let written = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&tmp_path)?;
        file.write_all(envelope.as_bytes())?;
        file.flush()?;
        std::fs::rename(&tmp_path, &req_path)?;
        Ok(())
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
        let _ = std::fs::remove_file(&req_path);
        return UnixFrameOutcome::ConnectRefusedOrBlocked;
    }
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    let mut poll_ms = 2u64;
    loop {
        if let Ok(meta) = std::fs::symlink_metadata(&res_path)
            && meta.file_type().is_file()
            && meta.len() <= 2 * 1024 * 1024
            && let Ok(raw) = std::fs::read(&res_path)
        {
            let _ = std::fs::remove_file(&res_path);
            let Ok(parsed) = serde_json::from_slice::<Value>(&raw) else {
                return UnixFrameOutcome::TransportError;
            };
            let status = parsed["status"].as_u64().unwrap_or(500) as u16;
            let body = parsed["body"].as_str().unwrap_or_default().to_owned();
            return UnixFrameOutcome::Response {
                status,
                body: bytes::Bytes::from(body),
            };
        }
        if Instant::now() >= deadline {
            let _ = std::fs::remove_file(&req_path);
            let _ = std::fs::remove_file(&res_path);
            return UnixFrameOutcome::Timeout;
        }
        tokio::time::sleep(Duration::from_millis(poll_ms)).await;
        poll_ms = (poll_ms + 2).min(12);
    }
}

#[cfg(unix)]
fn read_socket_dir_bearer(socket_path: &std::path::Path) -> Option<String> {
    let auth_path = socket_path.parent()?.join(".auth");
    let meta = std::fs::symlink_metadata(&auth_path).ok()?;
    if !meta.file_type().is_file() || meta.len() == 0 || meta.len() > 256 {
        return None;
    }
    std::fs::read_to_string(&auth_path)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

async fn managed_transport(
    call: Option<(&str, Value)>,
    help: Option<&str>,
) -> Result<Value, Value> {
    use peer_protocol::orchestration::failure;
    let denied = || failure("PERMISSION_DENIED");
    #[cfg(unix)]
    let socket_path = std::env::var("PEER_CONTROL_SOCKET")
        .ok()
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute());
    #[cfg(not(unix))]
    let socket_path: Option<std::path::PathBuf> = None;

    let token = std::env::var("PEER_CONTROL_TOKEN")
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| {
            std::env::var("PEER_CONTROL_MCP_TOKEN")
                .ok()
                .filter(|v| !v.is_empty())
        })
        .or_else(|| {
            #[cfg(unix)]
            {
                socket_path.as_deref().and_then(read_socket_dir_bearer)
            }
            #[cfg(not(unix))]
            {
                None
            }
        })
        .ok_or_else(denied)?;
    let endpoint = std::env::var("PEER_CONTROL_URL")
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| {
            std::env::var("PEER_CONTROL_MCP_ENDPOINT")
                .ok()
                .filter(|v| !v.is_empty())
        });
    let valid_endpoint = endpoint.filter(|ep| {
        ep.strip_prefix("http://127.0.0.1:")
            .and_then(|s| s.strip_suffix("/mcp"))
            .and_then(|s| s.parse::<u16>().ok())
            .is_some()
    });

    if valid_endpoint.is_none() && socket_path.is_none() {
        return Err(denied());
    }
    let mut frames = vec![
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","peerHelp":help}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
    ];
    if let Some((name, arguments)) = &call {
        let frame = json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":name,"arguments":arguments}});
        peer_protocol::decode_unique_json(
            frame.to_string().as_bytes(),
            peer_protocol::JsonLimits {
                bytes: 65536,
                depth: 24,
                nodes: 8192,
                string_bytes: 65536,
            },
        )
        .map_err(|_| failure("INVALID_INPUT"))?;
        frames.push(frame);
    } else {
        frames.truncate(1);
    }

    let mut result = Value::Null;
    #[cfg(unix)]
    let mut use_unix = socket_path.is_some();
    #[cfg(unix)]
    let mut use_spool = false;
    #[cfg(not(unix))]
    let use_unix = false;

    let mut http_client: Option<reqwest::Client> = None;
    for frame in frames {
        let timeout_secs = if frame["id"] == 2 { 315 } else { 10 };
        #[cfg(unix)]
        let mut unix_done = false;
        #[cfg(unix)]
        if use_unix && let Some(ref sock) = socket_path {
            let outcome = if use_spool {
                post_unix_spool_frame(sock, &token, &frame, timeout_secs).await
            } else {
                match post_unix_socket_frame(sock, &token, &frame, timeout_secs).await {
                    UnixFrameOutcome::ConnectRefusedOrBlocked => {
                        let spooled =
                            post_unix_spool_frame(sock, &token, &frame, timeout_secs).await;
                        if matches!(spooled, UnixFrameOutcome::Response { .. }) {
                            use_spool = true;
                        }
                        spooled
                    }
                    other => other,
                }
            };
            match outcome {
                UnixFrameOutcome::Response { status, body } => {
                    if !(200..300).contains(&status) {
                        return Err(if matches!(status, 401 | 403) {
                            denied()
                        } else {
                            failure("HOST_UNAVAILABLE")
                        });
                    }
                    if frame.get("id").is_some() {
                        result = serde_json::from_slice(&body)
                            .map_err(|_| failure("HOST_UNAVAILABLE"))?;
                    }
                    unix_done = true;
                }
                UnixFrameOutcome::ConnectRefusedOrBlocked if valid_endpoint.is_some() => {
                    use_unix = false;
                }
                UnixFrameOutcome::Timeout => return Err(failure("RPC_TIMEOUT")),
                UnixFrameOutcome::ConnectRefusedOrBlocked | UnixFrameOutcome::TransportError => {
                    return Err(failure("HOST_UNAVAILABLE"));
                }
            }
        }
        #[cfg(not(unix))]
        let unix_done = false;

        if !unix_done {
            let Some(ref endpoint) = valid_endpoint else {
                return Err(failure("HOST_UNAVAILABLE"));
            };
            let client = match &http_client {
                Some(c) => c,
                None => {
                    let built = reqwest::Client::builder()
                        .no_proxy()
                        .redirect(reqwest::redirect::Policy::none())
                        .connect_timeout(std::time::Duration::from_secs(5))
                        .timeout(std::time::Duration::from_secs(10))
                        .build()
                        .map_err(|_| denied())?;
                    http_client.insert(built)
                }
            };
            let response = client
                .post(endpoint)
                .timeout(std::time::Duration::from_secs(timeout_secs))
                .bearer_auth(&token)
                .json(&frame)
                .send()
                .await
                .map_err(|e| {
                    if e.is_timeout() {
                        failure("RPC_TIMEOUT")
                    } else {
                        failure("HOST_UNAVAILABLE")
                    }
                })?;
            if !response.status().is_success() {
                return Err(if matches!(response.status().as_u16(), 401 | 403) {
                    denied()
                } else {
                    failure("HOST_UNAVAILABLE")
                });
            }
            if frame.get("id").is_none() {
                continue;
            }
            result = response
                .json()
                .await
                .map_err(|_| failure("HOST_UNAVAILABLE"))?;
        }
        if frame.get("id").is_none() {
            continue;
        }
        if let Some(code) = result["error"]["message"].as_str() {
            return Err(match code {
                "INVALID_ARGUMENTS" => failure("INVALID_INPUT"),
                "FORBIDDEN" | "NOT_FOUND" | "UNSUPPORTED_METHOD" | "BUS_RATE_LIMITED"
                | "OUTCOME_UNKNOWN" => failure(code),
                _ => failure(code),
            });
        }
    }
    if result["id"] == 1 {
        return Ok(result["result"].take());
    }
    let mut data = result["result"]["structuredContent"].take();
    if !data.is_object() {
        return Err(failure("HOST_UNAVAILABLE"));
    }
    if result["result"]["isError"] == true || data["ok"] == false || data["output"]["ok"] == false {
        let mut error = failure(
            data["error"]
                .as_str()
                .or_else(|| data["output"]["code"].as_str())
                .unwrap_or("PERMISSION_DENIED"),
        );
        let details = if data["details"].is_object() {
            &data["details"]
        } else {
            &data["output"]["details"]
        };
        if call
            .as_ref()
            .is_some_and(|(name, _)| name.starts_with("group_"))
        {
            peer_protocol::orchestration::group::copy_details(
                data["error"].as_str().unwrap_or_default(),
                details,
                &mut error["details"],
            );
        }
        if let Some(
            code @ ("PROFILE_SELECTION_REQUIRED"
            | "PROFILE_NOT_READY"
            | "PROFILE_NOT_FOUND"
            | "ROSTER_EDIT_DISABLED"),
        ) = details["causeCode"].as_str()
        {
            error = failure(code);
            error["details"] = details.clone();
            error["effect"] = json!("not_dispatched");
        }
        if data["error"] == "INVALID_INPUT"
            && data["stage"] == "validation"
            && data["effect"] == "not_dispatched"
        {
            for key in [
                "tool", "stage", "field", "reason", "expected", "actual", "hint", "example",
                "effect",
            ] {
                if let Some(value) = data.get(key) {
                    error[key] = value.clone();
                }
            }
        }
        return Err(error);
    }
    if data["output"]["ok"] == true {
        let mut output = data["output"].take();
        if let Some(evidence) = data.get("evidenceRef") {
            output["evidenceRef"] = evidence.clone();
        }
        return Ok(output);
    }
    if let Some(op) = call.as_ref().and_then(|(_, arguments)| {
        arguments
            .get("operation_id")
            .or_else(|| arguments.get("idempotency_key"))
    }) {
        data["operationId"] = op.clone()
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn worker_send_schema_and_host_share_the_character_limit_and_receipt_semantics() {
        let tool = ControlTool::WorkerSend;
        let max = tool.orchestration_schema()["properties"]["text"]["maxLength"]
            .as_u64()
            .unwrap() as usize;
        assert_eq!(max, 8_000);
        let validate = |text: &str| {
            tool.validate_orchestration(&json!({
                "run_id": "first", "text": text, "operation_id": "followup"
            }))
        };
        for unit in ["a", "核", "𠀀"] {
            assert!(validate(&unit.repeat(max)).is_ok());
            assert!(validate(&unit.repeat(max + 1)).is_err());
        }
        assert!(validate("  ").is_err());
        assert!(peer_policy::WORKER_FOLLOWUP_DISPATCH_RULE.contains(tool.description()));
        assert!(tool.description().contains("new run_id"));
    }

    #[test]
    fn installed_schemas_and_dispatch_reject_the_same_missing_and_invalid_fields() {
        for tool in installed() {
            let schema = tool.orchestration_schema();
            let mut input = json!({});
            for key in schema["required"].as_array().unwrap() {
                let name = key.as_str().unwrap();
                let field = &schema["properties"][name];
                input[name] = match name {
                    "group_id" => json!("12345678-1234-4000-8000-123456789abc"),
                    "member_bot_ids" => json!(["a", "b"]),
                    "brief" => json!({"title":"a","goal":"b","done_means":"c"}),
                    "questions" => {
                        json!([{"question_id":"q","prompt":"Choose","options":[{"id":"a","label":"A","recommended":true},{"id":"b","label":"B"}]}])
                    }
                    "kind" if tool == ControlTool::WaitCreate => json!("timer_once"),
                    _ if field["type"] == "object" => json!({}),
                    _ if field["type"] == "boolean" => json!(false),
                    _ if field["type"] == "integer" => json!(1),
                    _ if field["enum"].is_array() => field["enum"][0].clone(),
                    _ => json!("x"),
                };
            }
            if tool == ControlTool::WaitCreate {
                input["deadline_at"] = json!("2030-01-01T00:00:00Z");
            }
            assert_eq!(tool.validate_orchestration(&input), Ok(()), "{tool:?}");
            for key in schema["required"].as_array().unwrap() {
                let mut bad = input.clone();
                bad.as_object_mut().unwrap().remove(key.as_str().unwrap());
                assert!(tool.validate_orchestration(&bad).is_err(), "{tool:?} {key}");
            }
            for (name, field) in schema["properties"].as_object().unwrap() {
                let mut bad = input.clone();
                bad[name] = Value::Null;
                assert!(
                    tool.validate_orchestration(&bad).is_err(),
                    "{tool:?} {name}"
                );
                if field["enum"].is_array() {
                    bad[name] = json!("unsupported");
                    assert!(
                        tool.validate_orchestration(&bad).is_err(),
                        "{tool:?} {name}"
                    );
                }
            }
        }
    }

    #[test]
    fn wait_and_mail_conditionals_are_enforced() {
        for (mut input, key, value) in [
            (
                json!({"kind":"timer_once","operation_id":"op"}),
                "deadline_at",
                json!("2030-01-01T00:00:00Z"),
            ),
            (
                json!({"kind":"pr","operation_id":"op"}),
                "filter_json",
                json!({"repo":"a/b","pr":1,"events":["merged"]}),
            ),
            (
                json!({"kind":"process_exit","operation_id":"op"}),
                "filter_json",
                json!({"runId":"r","attemptId":"a","processRef":"p"}),
            ),
        ] {
            let validate = |v: &Value| ControlTool::WaitCreate.validate_orchestration(v);
            assert!(validate(&input).is_err());
            input[key] = value;
            assert_eq!(validate(&input), Ok(()));
            input["matter_id"] = "m".into();
            assert!(validate(&input).is_err());
            input["revision"] = 1.into();
            assert_eq!(validate(&input), Ok(()));
            input["once"] = false.into();
            assert!(validate(&input).is_err());
        }
        let mut reply = json!({"delivery_id":"d","summary":"s","disposition":"yielding_with_eta","operation_id":"op"});
        assert!(
            ControlTool::MailReply
                .validate_orchestration(&reply)
                .is_err()
        );
        reply["eta_ms"] = 1000.into();
        assert_eq!(
            ControlTool::MailReply.validate_orchestration(&reply),
            Ok(())
        );
    }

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

#[test]
fn adr160_round27_contract() {
    let preview = ControlTool::WorktreeCleanupPreview;
    assert_eq!(
        preview.orchestration_schema()["required"],
        json!(["worktree_id"])
    );
    assert!(preview.validate_orchestration(&json!({})).is_err());
    for name in ["bus_list_bots", "mail_send"] {
        assert!(ControlTool::from_wire_name(name).unwrap().is_lead_only());
    }
    assert!(
        ControlTool::WaitCreate.orchestration_schema()["properties"]["kind"]["enum"].is_array()
    );
}
#[test]
fn roster_control_is_strict_and_accepts_initial_revision() {
    let mut a = json!({"operation_id":"r32","expected_revision":0,"id":"art","name":"建模","runtime_instance_id":"sample","model_id":"auto","description":"制作模型"});
    ControlTool::BotRosterUpsert
        .validate_orchestration(&a)
        .unwrap();
    for key in [
        "workspace",
        "bot",
        "allowChatRosterEdit",
        "permission",
        "path",
        "credentials",
    ] {
        a[key] = json!("spoof");
        assert!(
            ControlTool::BotRosterUpsert
                .validate_orchestration(&a)
                .is_err()
        );
        a.as_object_mut().unwrap().remove(key);
    }
    assert!(ControlTool::WorkerStart.validate_orchestration(&json!({"matter_id":"m","revision":1,"spec_ref":"s","profile":"art","runtime_spec":{"instance_id":"x"},"operation_id":"abc"})).is_err());
}

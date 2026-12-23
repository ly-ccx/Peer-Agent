//! Shared scoped mail and search projections. Principals are host bindings,
//! never fields decoded from a tool call.
use crate::{
    bot_bus::{BotBus, BotMailHub, MailRequest, now},
    bot_search::BotSearch,
};
use peer_protocol::{bot_bus::BotBusAckAndReply, orchestration::*};
use peer_store::matter::{MatterStore, MatterStoreError, control_ops::Admission};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

type Reply = Result<Value, Value>;
fn invalid() -> Value {
    failure("INVALID_INPUT")
}
fn pagination(p: &Value, binding: &Value) -> Result<(u64, u64), Value> {
    let limit = p
        .get("limit")
        .map_or(Some(50), Value::as_u64)
        .filter(|n| (1..=100).contains(n))
        .ok_or_else(invalid)?;
    let cursor = p
        .get("cursor")
        .map(|c| c.as_str().ok_or_else(invalid))
        .transpose()?;
    let offset = page_offset(binding, cursor)
        .filter(|n| *n <= 100_000)
        .ok_or_else(invalid)?;
    Ok((offset, limit))
}

const PAGE_BYTES: usize = 44 * 1024;
fn page(
    rows: impl Iterator<Item = Value>,
    binding: &Value,
    offset: u64,
    limit: u64,
    max_bytes: usize,
) -> Reply {
    let mut out = json!({"ok":true,"version":1,"items":[]});

    let mut bytes = 0;
    for (i, row) in rows.enumerate() {
        bytes += row.to_string().len();
        if i as u64 == limit || bytes > max_bytes {
            if i == 0 {
                return Err(failure("SOURCE_UNAVAILABLE"));
            }
            out["nextCursor"] = page_cursor(binding, offset + i as u64).into();
            break;
        }
        out["items"].as_array_mut().unwrap().push(row);
    }
    Ok(out)
}
#[derive(Default)]
pub struct FileMatches {
    rows: Vec<Value>,
    scanned: usize,
    truncated: bool,
    limit: usize,
}
/// File matches use the existing bounded FileProvider under the caller's
/// read admission. Cross-workspace directory queries never fan out file reads.
pub async fn file_matches(
    home: &Path,
    ws: &str,
    root: &Path,
    query: &str,
    gate: peer_runtime::providers::EffectAdmission,
    cancel: peer_runtime::CancellationToken,
) -> Result<FileMatches, crate::ProjectError> {
    use peer_runtime::providers::{ProviderCall, ProviderRegistry, RuntimeMode};
    let denied = || crate::ProjectError::code("PERMISSION_DENIED");
    if query.trim().is_empty() || query.len() > 2048 {
        return Err(crate::ProjectError::code("INVALID_INPUT"));
    }
    let project = crate::ProjectRegistry::new(home)
        .get(ws)?
        .ok_or_else(denied)?;
    if Path::new(&project.real_path) != root {
        return Err(denied());
    }
    let next = {
        let mut providers = ProviderRegistry::for_project_agent();
        let projection = providers
            .project_for_mode(
                RuntimeMode::ProjectAgent,
                Some(&["local.file.search".to_owned()]),
            )
            .map_err(|_| denied())?;
        let mut effect = providers
            .prepare(
                &projection,
                "search_files",
                json!({"path":".","query":query,"max_results":200}),
                root,
                home,
            )
            .map_err(|_| denied())?;
        effect.admission(gate.for_project_search());
        let call = ProviderCall::for_host(ws, &uuid::Uuid::new_v4().to_string(), &crate::now_iso());
        effect.start(call, cancel).map_err(|_| denied())?
    };
    let mut out = next.await;
    if let Some(error) = out.error {
        return Err(crate::ProjectError::code(error));
    }
    let rows = out.output["matches"].as_array_mut().ok_or_else(denied)?;
    rows.retain_mut(|row| {
        let Some(text) = row["text"].as_str() else {
            return false;
        };
        if crate::memory_secret_reason(text).is_some() || crate::redact_shell_output(text) != text {
            return false;
        }
        row["text"] = json!(text.chars().take(2048).collect::<String>());
        row["kind"] = json!("file");
        row["workspaceId"] = json!(ws);
        true
    });
    Ok(FileMatches {
        rows: std::mem::take(rows),
        scanned: out.output["filesScanned"].as_u64().ok_or_else(denied)? as usize,
        truncated: out.output["filesTruncated"].as_bool().ok_or_else(denied)?,
        limit: out.output["fileCollectionLimit"]
            .as_u64()
            .ok_or_else(denied)? as usize,
    })
}

pub fn search(
    engine: &mut BotSearch,
    allowed: &[String],
    principal: &str,
    p: &Value,
    files: FileMatches,
) -> Reply {
    let query = p["query"]
        .as_str()
        .filter(|q| !q.trim().is_empty() && q.len() <= 2048)
        .ok_or_else(invalid)?;
    let scope = match p["scope"].as_str() {
        Some("conversations") => "conversations",
        Some("files") => "files",
        _ => "all",
    };
    let binding = if scope == "all" {
        json!(["search", principal, allowed, query])
    } else {
        json!(["search", principal, allowed, query, scope])
    };
    let (offset, limit) = pagination(p, &binding)?;
    let mut rows = Vec::new();
    let count = (offset + limit + 1) as usize;
    for ws in allowed.iter().filter(|_| scope != "files") {
        let (items, hits) = engine.search_domain(query, Some(ws), count, scope == "conversations");
        for item in items
            .into_iter()
            .filter(|r| scope == "all" && r.workspace_id == *ws)
        {
            rows.push(json!({"kind":"bot","workspaceId":ws,"title":item.profile.display_name,"text":item.preview}));
        }
        for mut hit in hits.into_iter().filter(|r| r.workspace_id == *ws) {
            if hit.text.len() > 8192 {
                let mut end = 8192;
                while !hit.text.is_char_boundary(end) {
                    end -= 1;
                }
                hit.text.truncate(end);
            }
            rows.push(json!(hit));
            if rows.len() >= count {
                break;
            }
        }
        if rows.len() >= count {
            break;
        }
    }
    if scope != "conversations" {
        rows.extend(files.rows);
    }
    // v1 promised both keys. Page once and mirror only the final bounded
    // result so old clients see exactly the same records, order and cursor.
    let mut out = page(
        rows.into_iter().skip(offset as usize),
        &binding,
        offset,
        limit,
        PAGE_BYTES / 2,
    )?;
    out["scope"] = json!(scope);
    out["filesScanned"] = json!(files.scanned);
    out["filesTruncated"] = json!(files.truncated);
    out["fileCollectionLimit"] = json!(files.limit);
    out["hits"] = out["items"].clone();
    Ok(out)
}

pub fn list_bots(bus: &BotBus, ws: &str, principal: &str, p: &Value) -> Reply {
    let status = p
        .get("status")
        .map(|v| {
            v.as_str()
                .filter(|s| BOT_STATUSES.contains(s))
                .ok_or_else(invalid)
        })
        .transpose()?;
    let binding = json!(["bus.list_bots", ws, principal, status]);
    let (offset, limit) = pagination(p, &binding)?;
    let peers = bus
        .peers(ws, status)
        .map_err(|e| failure(e.code))?
        .into_iter();
    page(
        peers.skip(offset as usize),
        &binding,
        offset,
        limit,
        PAGE_BYTES,
    )
}

pub fn inbox(bus: &BotBus, ws: &str, principal: &str, p: &Value) -> Reply {
    let binding = json!(["bus.inbox", ws, principal]);
    let (offset, limit) = pagination(p, &binding)?;
    let rows = bus
        .store
        .transaction(|tx| tx.control_inbox(ws, now(), offset, limit + 1))
        .map_err(|e| failure(e.code()))?;
    page(rows.into_iter(), &binding, offset, limit, PAGE_BYTES)
}

pub fn mail(
    home: &Path,
    bus: &BotBus,
    ws: &str,
    principal: &str,
    run: &str,
    method: &str,
    p: &Value,
) -> Reply {
    let op = p["operationId"]
        .as_str()
        .filter(|s| valid_operation(s))
        .ok_or_else(invalid)?;
    let mut body = p.clone();
    let obj = body.as_object_mut().ok_or_else(invalid)?;
    for key in ["operationId", "version", "workspaceId"] {
        obj.remove(key);
    }
    enum Mail {
        Send(MailRequest),
        Reply(BotBusAckAndReply),
    }
    // Keep the original wire fingerprint, but validate before reserving a key.
    let parent = p
        .get("replyTo")
        .map(|v| {
            v.as_str()
                .filter(|s| peer_protocol::bot_bus::valid_id(s))
                .ok_or_else(invalid)
        })
        .transpose()?;
    let request = match method {
        "bus.send" => {
            let kind = obj.remove("kind").ok_or_else(invalid)?;
            obj.insert("mailKind".into(), kind);
            obj.insert(
                "idempotencyKey".into(),
                crate::sha256_json(&json!(["control", ws, principal, op])).into(),
            );
            let mut packet = body.clone();
            let fields = packet.as_object_mut().ok_or_else(invalid)?;
            fields.remove("replyTo");
            if let Some(matter) = fields.remove("matterId") {
                let id = crate::matter::MatterService::new(home)
                    .resolve_matter_id(ws, matter.as_str().ok_or_else(invalid)?)
                    .map_err(|_| failure("NOT_FOUND"))?;
                fields.insert("structuredPayload".into(), json!({"matterId":id}));
            }
            let mut send = MailRequest::deserialize(&packet).map_err(|_| invalid())?;
            if principal != "owner"
                && !p["kind"]
                    .as_str()
                    .is_some_and(|kind| SEND_KINDS.contains(&kind))
            {
                return Err(invalid());
            }
            if [
                send.recipient_bot_id.as_str(),
                send.title.as_str(),
                send.summary.as_str(),
                op,
            ]
            .iter()
            .any(|s| {
                crate::memory_secret_reason(s).is_some() || crate::redact_shell_output(s) != *s
            }) {
                return Err(invalid());
            }
            send.validate(ws).map_err(|_| invalid())?;
            Mail::Send(send)
        }
        "bus.reply" => {
            let ack = BotBusAckAndReply::deserialize(&body).map_err(|_| invalid())?;
            ack.validate().map_err(|_| invalid())?;
            if crate::memory_secret_reason(&ack.summary).is_some()
                || crate::redact_shell_output(&ack.summary) != ack.summary
            {
                return Err(invalid());
            }
            Mail::Reply(ack)
        }
        _ => return Err(invalid()),
    };
    let id = match &request {
        Mail::Send(send) => &send.recipient_bot_id,
        Mail::Reply(ack) => &ack.delivery_id,
    };
    let store = MatterStore::new(home);
    let ticket = match store.admit_control(ws, principal, op, method, Some(id), &body) {
        Ok(Admission::Execute(t)) => t,
        Ok(Admission::Replay(mut data)) => {
            if data["ok"] == false {
                return Err(data);
            }
            data["replayed"] = true.into();
            return Ok(data);
        }
        Ok(Admission::Unknown) => return Err(failure("OUTCOME_UNKNOWN")),
        Err(MatterStoreError::OperationConflict) => return Err(failure("IDEMPOTENCY_CONFLICT")),
        Err(MatterStoreError::Schema { .. }) => return Err(failure("UNSUPPORTED_VERSION")),
        Err(_) => return Err(failure("SOURCE_UNAVAILABLE")),
    };
    let hub = BotMailHub(bus);
    let effect = match request {
        Mail::Send(send) => hub.send(ws, run, parent, send),
        Mail::Reply(ack) => hub.reply(ws, run, ack),
    };
    let receipt = match effect {
        Ok(mut result) => {
            result["ok"] = true.into();
            result["version"] = 1.into();
            result["operationId"] = op.into();
            if result["replayed"].is_null() {
                result["replayed"] = false.into();
            }
            result
        }
        Err(error) => {
            // These rejections roll back the bus transaction, including any reply
            // disposition. A rejection audit is not a delivered message.
            let code = normalize(error.code);
            if matches!(
                code,
                "RATE_LIMITED" | "INVALID_INPUT" | "PERMISSION_DENIED" | "NOT_FOUND"
            ) || error.code == "BUS_REPLY_CLOSED"
            {
                store
                    .abort_control(ticket)
                    .map_err(|_| failure("OUTCOME_UNKNOWN"))?;
                let mut rejected = failure(error.code);
                if code == "RATE_LIMITED" {
                    rejected["details"]["retryAfterMs"] = 3000.into();
                }
                return Err(rejected);
            }
            let _ = store.settle_control(ticket, None);
            return Err(failure("OUTCOME_UNKNOWN"));
        }
    };
    store
        .settle_control(ticket, Some(&receipt))
        .map_err(|_| failure("OUTCOME_UNKNOWN"))?;
    Ok(receipt)
}

use peer_runtime::control_mcp::{ControlTool, installed};
pub(crate) fn manifests() -> impl Iterator<Item = (String, Value)> {
    installed().map(|tool| {
        let name = tool.wire_name();
        let description = match tool {
            ControlTool::WaitList => "List one-shot waits in this project.",
            ControlTool::WaitShow => "Read a wait and its current version.",
            ControlTool::WaitCancel => "Cancel an armed wait by ID and version.",
            ControlTool::WaitCreate => "Create a one-shot wait. Supply revision for a Matter, and a future RFC 3339 deadline_at for timer_once.",

            ControlTool::MailInbox => "Read this Bot's inbox without acknowledging deliveries.",
            ControlTool::MailReply => "Acknowledge an open delivery using this recipient's authority.",
            _ => tool.description(),
        };
        let manifest=json!({
            "capabilityId":tool.orchestration_capability(),"displayName":name,
            "description":description,"sideEffectLevel":if tool.is_read_only(){"L1"}else{"L2"},
            "modeScopes":["project_agent"],"inputSchema":tool.orchestration_schema()
        });
        (name.into(),manifest)
    })
}
pub(crate) fn tool_for(cap: &str) -> Option<ControlTool> {
    installed().find(|t| t.orchestration_capability() == Some(cap))
}
pub(crate) fn execute(
    home: &Path,
    supervisor: &crate::SessionSupervisor,
    state: &mut crate::provider::TurnExecutionState,
    tool: ControlTool,
    args: &Value,
    files: FileMatches,
    epoch: &str,
) -> Result<Value, crate::ProjectError> {
    use crate::ProjectError;
    let ws = &state.workspace_id;
    tool.validate_orchestration(args)
        .map_err(|_| ProjectError::code("INVALID_INPUT"))?;
    if tool.is_roster() {
        return crate::subagent_roster::execute(home, supervisor, state, tool, args);
    }
    let principal = format!("bot:{ws}");
    let result = match tool {
        ControlTool::MatterCreate => {
            return crate::matter::MatterService::new(home)
                .control_create(supervisor, state, args)
                .map_err(|e| e.project_error());
        }
        ControlTool::ProjectSearch if args["scope"] == "conversations" => {
            // Single retained slot across calls. Never hold the lock during disk or SQLite work.
            struct Slot {
                home: std::path::PathBuf,
                principal: String,
                turn: String,
                engine: BotSearch,
            }
            static SLOT: std::sync::Mutex<Option<Slot>> = std::sync::Mutex::new(None);
            let prior = SLOT.lock().ok().and_then(|mut slot| slot.take());
            let mut engine = prior
                .filter(|s| s.home == home && s.principal == principal && s.turn == state.turn_id)
                .map(|s| s.engine)
                .unwrap_or_else(|| BotSearch::new(home));
            let result = search(
                &mut engine,
                std::slice::from_ref(ws),
                &principal,
                args,
                files,
            );
            if let Ok(mut slot) = SLOT.lock() {
                *slot = Some(Slot {
                    home: home.to_owned(),
                    principal,
                    turn: state.turn_id.clone(),
                    engine,
                });
            }
            result
        }
        ControlTool::ProjectSearch => search(
            &mut BotSearch::new(home),
            std::slice::from_ref(ws),
            &principal,
            args,
            files,
        ),
        ControlTool::HostLeaseRequest
        | ControlTool::HostLeaseStatus
        | ControlTool::HostLeaseRelease
        | ControlTool::BusBroadcast => crate::bot_bus::host_control(
            supervisor.scheduler().bus()?,
            ws,
            if tool == ControlTool::BusBroadcast {
                &state.turn_id
            } else {
                epoch
            },
            state.bus_parent.as_deref(),
            tool,
            args,
            &principal,
        ),
        ControlTool::BusListBots
        | ControlTool::MailSend
        | ControlTool::MailInbox
        | ControlTool::MailReply => {
            crate::bot_bus::tools::control_mail(supervisor.scheduler().bus()?, state, tool, args)
        }
        ControlTool::MatterSpecWrite => {
            return super::workbench::execute(home, supervisor, state, tool, args);
        }
        ControlTool::MatterAsk | ControlTool::MatterCiteReply => {
            return super::gates::execute(home, supervisor, state, tool, args);
        }
        _ if tool.wire_name().starts_with("wait_") => {
            return super::waits::execute(home, supervisor, state, tool, args);
        }
        _ if tool.wire_name().starts_with("work") => {
            return super::workbench::execute(home, supervisor, state, tool, args);
        }
        _ => return Err(ProjectError::code("UNSUPPORTED_METHOD")),
    };
    Ok(result.unwrap_or_else(|e| e))
}

pub use super::waits::event_waits;

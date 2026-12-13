//! ADR 151 projections. The host supplies the sender, writer generation
//! and causal parent. No caller can choose a different lease holder.
use super::*;
use peer_protocol::orchestration::{failure, normalize};
use peer_runtime::control_mcp::ControlTool;
use peer_store::matter::{MatterStore, MatterStoreError, control_ops::Admission};

fn resource(args: &Value) -> Result<wire::HostResourceKind> {
    let kind = if args["resource"] == "local_port" {
        json!({"local_port":args["port"]})
    } else {
        args["resource"].clone()
    };
    serde_json::from_value(kind).map_err(|_| reject("INVALID_INPUT"))
}

fn project_lease(lease: &Value) -> Value {
    let mut result = json!({"leaseId":lease["id"],"fencingToken":lease["token"],"holderBotId":lease["holder"],
        "state":lease["state"],"expiresAtMs":lease["expires"],"resource":lease["resource"]});
    if let Some(port) = lease["resource"].get("local_port") {
        result["resource"] = json!("local_port");
        result["port"] = port.clone();
    }
    result
}

fn status(bus: &BotBus, args: &Value) -> Result<Value> {
    let filter = args.get("resource").map(|_| resource(args)).transpose()?;
    let (mut leases, waiters) = bus
        .store
        .transaction(|tx| Ok((tx.coordination_leases()?, tx.coordination_waiters()?)))?;
    leases.sort_by_key(|l| (l.created, l.token, l.id.clone()));
    let mut out = json!({"ok":true,"version":1,"leases":[],"queue":[],"truncated":false});
    let mut bytes = 0;
    let include = |r| {
        filter.is_none_or(|wanted| wanted == r) && r != wire::HostResourceKind::DesktopForeground
    };
    let at = now();
    let active = leases
        .iter()
        .filter(|l| include(l.resource) && l.expires > at)
        .map(|l| ("leases", project_lease(&json!(l))));
    let queued = waiters
        .into_iter()
        .filter(|(r, _)| include(*r))
        .map(|(r, id)| {
            let mut row = json!({"resource":r,"holderBotId":id});
            if let wire::HostResourceKind::LocalPort(port) = r {
                row["resource"] = "local_port".into();
                row["port"] = port.into();
            }
            ("queue", row)
        });
    for (key, row) in active.chain(queued) {
        bytes += row.to_string().len() + 1;
        if bytes > 44 * 1024 {
            out["truncated"] = true.into();
            break;
        }
        out[key].as_array_mut().unwrap().push(row);
    }
    Ok(out)
}

fn broadcast(args: &Value, key: &str) -> Result<wire::BroadcastPublishRequest> {
    let mut packet = args.clone();
    let filter = packet
        .as_object_mut()
        .unwrap()
        .remove("target_filter")
        .ok_or_else(|| reject("INVALID_INPUT"))?;
    let mut target = json!({});
    for (k, v) in filter.as_object().ok_or_else(|| reject("INVALID_INPUT"))? {
        let name = match k.as_str() {
            "activity_states" => "activityStates",
            "resource_tags_any" => "resourceTagsAny",
            "team_ids" => "teamIds",
            "include_bot_ids" => "includeBotIds",
            "exclude_bot_ids" => "excludeBotIds",
            "include_global_bot" => "includeGlobalBot",
            _ => return Err(reject("INVALID_INPUT")),
        };
        target[name] = v.clone();
    }
    packet["targetFilter"] = target;
    for (k, to) in [
        ("requested_action", "requestedAction"),
        ("expects_reply", "expectsReply"),
        ("ttl_ms", "ttlMs"),
        ("lease_ref", "leaseRef"),
        ("reply_deadline_ms", "replyDeadlineMs"),
        ("structured_payload", "structuredPayload"),
    ] {
        if let Some(v) = packet.as_object_mut().unwrap().remove(k) {
            packet[to] = v;
        }
    }
    packet.as_object_mut().unwrap().remove("idempotency_key");
    packet["idempotencyKey"] = json!(key);
    let body = packet.to_string();
    if crate::memory_secret_reason(&body).is_some() || crate::redact_shell_output(&body) != body {
        return Err(reject("INVALID_INPUT"));
    }
    wire::decode(
        &wire::bounded(&packet, wire::PACKET_BYTES).map_err(reject)?,
        wire::PACKET_BYTES,
    )
    .map_err(reject)
}

/// Leases belong to the writer generation, broadcasts to the issuing turn.
/// Both identities come from the host after lease admission.
pub fn host_control(
    bus: &BotBus,
    ws: &str,
    run_id: &str,
    parent: Option<&str>,
    tool: ControlTool,
    args: &Value,
    principal: &str,
) -> std::result::Result<Value, Value> {
    tool.validate_orchestration(args)
        .map_err(|_| failure("INVALID_INPUT"))?;
    if tool == ControlTool::HostLeaseStatus {
        return status(bus, args).map_err(|_| failure("SOURCE_UNAVAILABLE"));
    }
    if run_id.is_empty() {
        return Err(failure("LEASE_REQUIRED"));
    }
    let op = args
        .get("operation_id")
        .or_else(|| args.get("idempotency_key"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let store = MatterStore::new(&bus.home);
    let ticket = match store.admit_control(ws, principal, &op, tool.wire_name(), parent, args) {
        Ok(Admission::Replay(mut v)) => {
            v["replayed"] = true.into();
            return Ok(v);
        }
        Ok(Admission::Unknown) => return Err(failure("OUTCOME_UNKNOWN")),
        Ok(Admission::Execute(t)) => t,
        Err(MatterStoreError::OperationConflict) => return Err(failure("IDEMPOTENCY_CONFLICT")),
        Err(_) => return Err(failure("SOURCE_UNAVAILABLE")),
    };
    let run = || -> Result<Value> {
        let leases = HostResourceLease(bus);
        match tool {
            ControlTool::HostLeaseRequest => {
                let result = leases.reserve(
                    ws,
                    run_id,
                    resource(args)?,
                    args["ttl_ms"].as_u64().unwrap_or(600_000),
                    args["wait"] == true,
                    true,
                )?;
                if result["ok"] == false {
                    return Ok(result);
                }
                Ok(project_lease(&result["lease"]))
            }
            ControlTool::HostLeaseRelease => {
                let id = args["lease_id"]
                    .as_str()
                    .ok_or_else(|| reject("INVALID_INPUT"))?;
                let token = args["fencing_token"]
                    .as_u64()
                    .ok_or_else(|| reject("INVALID_INPUT"))?;
                let lease = bus
                    .store
                    .transaction(|tx| tx.lease(id))?
                    .ok_or_else(|| reject("NOT_FOUND"))?;
                if lease.holder != ws || lease.resource == wire::HostResourceKind::DesktopForeground
                {
                    return Err(reject("FORBIDDEN"));
                }
                if token != lease.token {
                    return Err(reject("VERSION_CONFLICT"));
                }
                leases.release(Some(ws), id, token)
            }
            ControlTool::BusBroadcast => {
                let key = crate::sha256_json(&json!(["broadcast", ws, principal, op]));
                let mut receipt =
                    HostBroadcastBus(bus).publish(ws, run_id, parent, broadcast(args, &key)?)?;
                receipt["sourceOrigin"] =
                    json!(peer_protocol::memory::MemorySourceOrigin::HostBroadcast);
                Ok(receipt)
            }
            _ => Err(reject("UNSUPPORTED_METHOD")),
        }
    };
    let mut result = match run() {
        Ok(v) => v,
        Err(e) => {
            store
                .abort_control(ticket)
                .map_err(|_| failure("OUTCOME_UNKNOWN"))?;
            let mut error = failure(match e.code {
                "LEASE_NOT_OWNED" | "FORBIDDEN" => "FORBIDDEN",
                code if normalize(code) == "INTERNAL" => "INVALID_INPUT",
                code => code,
            });
            if matches!(e.code, "FORBIDDEN" | "LEASE_NOT_OWNED") {
                error["code"] = "FORBIDDEN".into();
            }
            error["details"]["causeCode"] = e.code.into();
            return Err(error);
        }
    };
    if result["ok"].is_null() {
        result["ok"] = true.into();
    }
    result["version"] = 1.into();
    result["operationId"] = op.into();
    if result["replayed"].is_null() {
        result["replayed"] = false.into();
    }
    store
        .settle_control(ticket, Some(&result))
        .map_err(|_| failure("OUTCOME_UNKNOWN"))?;
    Ok(result)
}

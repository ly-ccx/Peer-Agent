use super::*;
use serde::Deserialize;
pub const CAPABILITIES: [&str; 7] = [
    "local.bus.list_bots",
    "local.bus.send",
    "local.bus.reply",
    "local.bus.broadcast",
    "local.host.lease.request",
    "local.host.lease.release",
    "local.host.lease.status",
];
pub(crate) fn manifests() -> Vec<(String, Value)> {
    let text = json!({"type":"string"});
    let num = json!({"type":"integer"});
    let bool_ = json!({"type":"boolean"});
    let refs = json!({"type":"array","maxItems":8,"items":text});
    let resource = json!({"oneOf":[{"enum":["gpu_exclusive","heavy_build_slots","audio_realtime"]},{"type":"object","properties":{"local_port":{"type":"integer","minimum":1,"maximum":65535}},"required":["local_port"],"additionalProperties":false}]});
    [
        ("list_local_bots","List enabled local peers and read up to four silent messages from your inbox.",json!({}),vec![]),
        ("send_bot_mail","Send an asynchronous question, handoff, or silent status. Reply to a delivery using reply_to_bot.",json!({"recipientBotId":text,"mailKind":{"enum":["question","handoff","status"]},"idempotencyKey":text,"title":text,"summary":text,"correlationId":text,"replyDeadlineMs":num,"structuredPayload":{},"artifactRefs":refs}),vec!["recipientBotId","mailKind","idempotencyKey","title","summary"]),
        ("reply_to_bot","Acknowledge a specific delivery using the receiving Bot's own authority.",json!({"deliveryId":text,"disposition":{"enum":["accepted_immediate","yielding_with_eta","busy_cannot_yield","answered","declined_policy"]},"etaMs":num,"localResourcesClear":bool_,"fencingTokenAcked":num,"summary":text,"structuredPayload":{},"artifactRefs":refs}),vec!["deliveryId","disposition","summary"]),
        ("broadcast_to_bots","Publish a bounded resource coordination message to matching local peers.",json!({"topic":{"enum":["host.gpu.exclusive","host.compute.heavy_build","host.audio.exclusive","host.port.conflict","host.env.changed","repo.shared.updated","release.train.status"]},"severity":{"enum":["advisory","coordination","urgent"]},"requestedAction":{"enum":["inform_only","report_eta","pause_heavy_workers","drain_and_ack","resume_queued"]},"targetFilter":{"type":"object","properties":{"activityStates":{"type":"array","items":{"enum":["idle","running_heavy_worker","running_any_worker"]}},"resourceTagsAny":{"type":"array","items":text},"teamIds":{"type":"array","items":text},"includeBotIds":{"type":"array","items":text,"maxItems":32},"excludeBotIds":{"type":"array","items":text},"includeGlobalBot":bool_},"additionalProperties":false},"idempotencyKey":text,"title":text,"summary":text,"correlationId":text,"leaseRef":text,"structuredPayload":{},"artifactRefs":refs,"expectsReply":bool_,"replyDeadlineMs":num,"ttlMs":num}),vec!["topic","severity","requestedAction","targetFilter","idempotencyKey","title","summary","expectsReply"]),
        ("request_host_lease","Reserve a managed resource. Wait for lease_granted before starting exclusive work.",json!({"resource":resource,"ttlMs":num,"wait":bool_}),vec!["resource"]),
        ("release_host_lease","Release your own lease with its current fencing token.",json!({"leaseId":text,"fencingToken":num}),vec!["leaseId","fencingToken"]),
        ("host_lease_status","Inspect managed resource reservations.",json!({}),vec![]),
    ].into_iter().zip(CAPABILITIES).map(|((name,description,props,required),id)|(name.into(),json!({"capabilityId":id,"displayName":name,"description":description,"sideEffectLevel":if id==CAPABILITIES[0]||id==CAPABILITIES[6]{"L1"}else{"L2"},"modeScopes":["project_agent"],"inputSchema":{"type":"object","properties":props,"additionalProperties":false,"required":required}}))).collect()
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    resource: wire::HostResourceKind,
    ttl_ms: Option<u64>,
    #[serde(default)]
    wait: bool,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Release {
    lease_id: String,
    fencing_token: u64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}
fn args<T: serde::de::DeserializeOwned>(value: &Value, limit: usize) -> Result<T> {
    wire::decode(&wire::bounded(value, limit).map_err(reject)?, limit).map_err(reject)
}
pub(crate) fn control_mail(
    bus: &BotBus,
    state: &crate::provider::TurnExecutionState,
    tool: peer_runtime::control_mcp::ControlTool,
    args: &Value,
) -> std::result::Result<Value, Value> {
    use crate::orchestration::services;
    let ws = &state.workspace_id;
    let principal = format!("bot:{ws}");
    match tool {
        peer_runtime::control_mcp::ControlTool::BusListBots => {
            services::list_bots(bus, ws, &principal, args)
        }
        peer_runtime::control_mcp::ControlTool::MailSend => {
            let mut p = json!({"recipientBotId":args["to_bot_id"],"kind":args["kind"],"title":args["subject"],"summary":args["body"],"operationId":args.get("idempotency_key").cloned().unwrap_or_else(||json!(uuid::Uuid::new_v4().to_string()))});
            if let Some(matter) = args.get("matter_id") {
                p["matterId"] = matter.clone();
            }
            if let Some(parent) = &state.bus_parent {
                if args.get("reply_to").is_some_and(|v| v != parent) {
                    return Err(peer_protocol::orchestration::failure("INVALID_INPUT"));
                }
                p["replyTo"] = json!(parent);
            } else if let Some(parent) = args.get("reply_to") {
                p["replyTo"] = parent.clone();
            }
            services::mail(
                &bus.home,
                bus,
                ws,
                &principal,
                &state.turn_id,
                "bus.send",
                &p,
            )
        }
        peer_runtime::control_mcp::ControlTool::MailInbox => {
            services::inbox(bus, ws, &principal, args)
        }
        peer_runtime::control_mcp::ControlTool::MailReply => {
            let p = json!({"deliveryId":args["delivery_id"],"operationId":args["operation_id"],"disposition":args["disposition"],"summary":args["summary"],"etaMs":args["eta_ms"]});
            services::mail(
                &bus.home,
                bus,
                ws,
                &principal,
                &state.turn_id,
                "bus.reply",
                &p,
            )
        }
        _ => Err(peer_protocol::orchestration::failure("UNSUPPORTED_METHOD")),
    }
}

pub(crate) fn execute(
    bus: &BotBus,
    cap: &str,
    value: &Value,
    state: &crate::provider::TurnExecutionState,
    epoch: &str,
) -> Result<Value> {
    wire::bounded(
        value,
        if cap == "local.bus.reply" {
            wire::REPLY_BYTES
        } else {
            wire::PACKET_BYTES
        },
    )
    .map_err(reject)?;
    let me = &state.workspace_id;
    let run = &state.turn_id;
    if let Some(refs) = value["artifactRefs"]
        .as_array()
        .filter(|items| !items.is_empty())
    {
        if refs.len() > 8 {
            return Err(reject(wire::INVALID));
        }
        let refs = refs
            .iter()
            .map(Value::as_str)
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| reject("BUS_UNKNOWN_ARTIFACT"))?;
        use peer_store::ToolProvenance;
        let source = ToolProvenance::new(&bus.home);
        let owned = if let Some(turn) = &state.logical {
            let service = crate::matter::MatterService::new(&bus.home);
            refs.iter()
                .filter_map(|r| {
                    service
                        .foreground_evidence(
                            me,
                            turn.task.as_ref().map(|(id, _)| id.as_str()),
                            &[r.to_string()],
                        )
                        .ok()
                })
                .flatten()
                .filter(|row| row["conversationId"] == state.conversation_id)
                .collect()
        } else {
            source.list_for_conversation(&state.conversation_id, None)?
        };
        let mut missing: Vec<_> = refs
            .into_iter()
            .filter(|reference| {
                !owned
                    .iter()
                    .any(|row| ToolProvenance::owns_reference(row, reference))
            })
            .collect();
        if !missing.is_empty() {
            let supervisor = crate::SessionSupervisor::new(&bus.home, None);
            let reports = state.read_result_revisions.iter().chain(
                state
                    .wake_reports
                    .iter()
                    .map(|(session, report)| (session, &report.summary.updated_at)),
            );
            for (session, revision) in reports {
                let Ok(plan) = supervisor.plan_for_bot(me, &state.conversation_id, session) else {
                    continue;
                };
                if plan["updatedAt"] != revision.as_str() {
                    continue;
                }
                let observations = source.list_for_plan_record(&plan, None)?;
                missing.retain(|reference| {
                    !observations
                        .iter()
                        .any(|row| ToolProvenance::owns_reference(row, reference))
                });
                if missing.is_empty() {
                    break;
                }
            }
            if !missing.is_empty() {
                return Err(reject("BUS_UNKNOWN_ARTIFACT"));
            }
        }
    }
    match cap {
        "local.bus.list_bots" => {
            let _: Empty = args(value, wire::PACKET_BYTES)?;
            let mut result = bus.list()?;
            let (passive, awaiting) = bus.store.transaction(|tx| {
                Ok((tx.read_passive(me, now())?, tx.awaiting_replies(me, now())?))
            })?;
            if !awaiting.is_empty() {
                result["awaitingReplies"] = json!(awaiting);
            }
            if !passive.is_empty() {
                result["passiveInbox"] = json!(passive);
            }
            Ok(result)
        }
        "local.bus.send" => BotMailHub(bus).send(
            me,
            run,
            state.bus_parent.as_deref(),
            args(value, wire::PACKET_BYTES)?,
        ),
        "local.bus.reply" => {
            match BotMailHub(bus).reply(me, run, args(value, wire::REPLY_BYTES)?) {
                Err(error) if error.code == "LEASE_WORKERS_STILL_ACTIVE" => {
                    let workers = bus.store.transaction(|tx| tx.workers())?;
                    let active: Vec<_> = workers
                        .iter()
                        .filter(|w| w.bot == *me)
                        .map(|w| {
                            json!({
                                "runId":w.session,"taskTitle":w.title,"resourceTags":w.resource_tags
                            })
                        })
                        .collect();
                    Ok(json!({"ok":false,"code":error.code,"activeWorkers":active}))
                }
                result => result,
            }
        }
        "local.bus.broadcast" => HostBroadcastBus(bus).publish(
            me,
            run,
            state.bus_parent.as_deref(),
            args(value, wire::PACKET_BYTES)?,
        ),
        "local.host.lease.request" => {
            let r: Request = args(value, wire::PACKET_BYTES)?;
            HostResourceLease(bus).reserve(
                me,
                epoch,
                r.resource,
                r.ttl_ms.unwrap_or(600_000),
                r.wait,
                true,
            )
        }
        "local.host.lease.release" => {
            let r: Release = args(value, wire::PACKET_BYTES)?;
            HostResourceLease(bus).release(Some(me), &r.lease_id, r.fencing_token)
        }
        "local.host.lease.status" => {
            let _: Empty = args(value, wire::PACKET_BYTES)?;
            Ok(json!({"leases":bus.store.transaction(|tx|tx.coordination_leases())?}))
        }
        _ => Err(reject(wire::INVALID)),
    }
}

//! Owner controls are available to authenticated local daemon clients.
use crate::{protocol::RpcError, server::ServerContext};
use peer_project_agent::bot_bus::HostResourceLease;
use peer_protocol::bot_bus as wire;
use serde::Deserialize;
use serde_json::{Value, json};
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Page {
    #[serde(default)]
    after: u64,
    limit: Option<u16>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Force {
    lease_id: String,
    fencing_token: u64,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Mute {
    bot_id: Option<String>,
    muted: bool,
}
pub(crate) fn handle(ctx: &ServerContext, method: &str, params: Value) -> Result<Value, RpcError> {
    if !ctx.daemon_runtime() {
        return Ok(json!({"ok":false,"code":"DAEMON_REQUIRED"}));
    }
    let bytes = match wire::bounded(&params, wire::PACKET_BYTES) {
        Ok(b) => b,
        Err(code) => return Ok(json!({"ok":false,"code":code})),
    };
    let bus = ctx
        .project_host
        .host()
        .supervisor()
        .scheduler()
        .bus()
        .map_err(|_| RpcError::internal_error("BUS_STORAGE_UNAVAILABLE"))?;
    let invalid = |_| RpcError::invalid_params("Invalid bus parameters");
    let value: peer_project_agent::bot_bus::Result<Value> = match method {
        "bus.trace" => {
            let r: Page = wire::decode(&bytes, wire::PACKET_BYTES).map_err(invalid)?;
            bus.store
                .transaction(|tx| {
                    let rows = tx.trace(r.after, r.limit.unwrap_or(100))?;
                    let seq = rows.last().map_or(r.after, |e| e.seq);
                    let mut events = Vec::with_capacity(rows.len());
                    for row in rows {
                        let mut event = json!(row);
                        if wire::valid_id(&row.subject)
                            && let Some((kind, title)) = tx.audit_subject(&row.subject)?
                        {
                            event["subjectType"] = json!(kind);
                            event["title"] = json!(title);
                        }
                        events.push(event);
                    }
                    Ok(json!({"seq":seq,"events":events}))
                })
                .map_err(Into::into)
        }
        "bus.message" => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase", deny_unknown_fields)]
            struct Lookup {
                message_id: String,
            }
            let r: Lookup = wire::decode(&bytes, wire::PACKET_BYTES).map_err(invalid)?;
            bus.store.transaction(|tx|Ok(json!({"record":tx.message(&r.message_id)?.map(|b|wire::decode::<Value>(&b,wire::PACKET_BYTES)).transpose()?}))).map_err(Into::into)
        }
        "bus.delivery" => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase", deny_unknown_fields)]
            struct Lookup {
                delivery_id: String,
            }
            let r: Lookup = wire::decode(&bytes, wire::PACKET_BYTES).map_err(invalid)?;
            let detail = bus
                .store
                .transaction(|tx| tx.delivery_detail(&r.delivery_id));
            detail.map_err(Into::into).and_then(|mut detail| {
                if let (Some(bot),Some(conv)) = (detail["envelope"]["recipientBotId"].as_str(),detail["conversationId"].as_str()) {
                    let store = peer_store::ApprovalStore::new(ctx.project_host.host().data_home());
                    let approvals: Vec<_> = store.list(Some(bot), None)?.into_iter()
                        .filter(|row| peer_store::ApprovalStore::is_project_turn(row) && row["conversationId"] == conv)
                        .map(|row| json!({"approvalId":row["approvalId"],"workspaceId":row["workspaceId"],"state":row["state"],"capabilityId":row["capabilityId"],"policyRevision":row["policyRevision"],"turnId":row["turnId"]}))
                        .collect();
                    detail["approvals"] = json!(approvals);
                }
                Ok(detail)
            })
        }
        "lease.list" if params == json!({}) => bus
            .store
            .transaction(|tx| {
                Ok(json!({"seq":tx.cursor()?,"leases":tx.coordination_leases()?,"mutes":tx.mutes()?}))
            })
            .map_err(Into::into),
        "lease.force_release" => {
            let r: Force = wire::decode(&bytes, wire::PACKET_BYTES).map_err(invalid)?;
            HostResourceLease(bus).release(None, &r.lease_id, r.fencing_token)
        }
        "bus.set_mute" => {
            let r: Mute = wire::decode(&bytes, wire::PACKET_BYTES).map_err(invalid)?;
            if r.bot_id
                .as_deref()
                .is_some_and(|id| !peer_project_agent::is_uuid_v4(id))
            {
                return Err(invalid(wire::INVALID));
            }
            let scope = r.bot_id.as_deref().unwrap_or("*");
            bus.store
                .transaction(|tx| {
                    tx.mute(scope, r.muted, chrono::Utc::now().timestamp_millis())?;
                    Ok(json!({"mutes":tx.mutes()?}))
                })
                .map_err(Into::into)
        }
        _ => return Err(RpcError::method_not_found(method)),
    };
    Ok(match value {
        Ok(mut v) => {
            v["ok"] = json!(true);
            if method == "bus.set_mute" {
                bus.wake.notify_one();
            }
            v
        }
        Err(e) => json!({"ok":false,"code":e.code}),
    })
}

use crate::{protocol::RpcError, server::ServerContext};
use peer_project_agent::{
    ProjectError, group_chat::GroupChatOrchestrator, workspace_index::IndexPage,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::sync::Arc;

pub(crate) async fn handle(
    ctx: &Arc<ServerContext>,
    method: &str,
    params: Value,
) -> Result<Value, RpcError> {
    let mut params = if params.is_null() { json!({}) } else { params };
    if let Some(legacy) = params.as_object_mut().and_then(|p| p.remove("groupId")) {
        if params.get("groupChatId").is_some() {
            return Err(invalid());
        }
        params["groupChatId"] = legacy;
    }
    if !params.is_object() {
        return Err(RpcError::invalid_params("Expected group parameters"));
    }
    if !matches!(method, "list" | "get" | "window") && !ctx.daemon_runtime() {
        return Ok(json!({"ok":false,"code":"DAEMON_REQUIRED"}));
    }
    let id = params["groupChatId"].as_str().map(str::to_owned);
    let cancel_approval = (method == "send" && params["correction"]["cancelPending"] == true)
        .then(|| {
            params["correction"]["approvalId"]
                .as_str()
                .map(str::to_owned)
        })
        .flatten();
    if method == "cancel" {
        let id = required_id(&params)?;
        let turn = params["turnId"].as_str().ok_or_else(invalid)?;
        let scope = params["scope"].as_str().ok_or_else(invalid)?;
        let result = ctx.project_host.cancel_group(id, turn, scope);
        if result["ok"] == true {
            ctx.project_host.publish_group(id).await;
            if result["status"] == "cancelled" {
                ctx.project_host.wake_group(id.into());
            }
        }
        return Ok(result);
    }
    let home = ctx.config.data_home.clone();
    let task = method.to_owned();
    let result = tokio::task::spawn_blocking(move || {
        dispatch(&GroupChatOrchestrator::new(&home), &task, params)
    })
    .await
    .map_err(|_| RpcError::internal_error("GROUP_UNAVAILABLE"))??;
    if result["ok"] == true {
        if let Some(approval) = cancel_approval {
            ctx.project_host.settle_live_approval(
                &approval,
                peer_runtime::session_host::LocalPermissionDecision::Cancel,
            );
        }
        let changed = if method == "create" {
            result["meta"]["id"].as_str()
        } else if matches!(method, "update" | "archive" | "newConversation" | "send") {
            id.as_deref()
        } else {
            None
        };
        if let Some(id) = changed {
            ctx.project_host
                .group_committed(id.into(), method == "send");
        }
    }
    Ok(result)
}

fn dispatch(
    groups: &GroupChatOrchestrator,
    method: &str,
    params: Value,
) -> Result<Value, RpcError> {
    let limit = params["limit"]
        .as_u64()
        .and_then(|limit| usize::try_from(limit).ok());
    let result = match method {
        "list" => groups
            .list(
                params["archived"].as_bool(),
                &IndexPage {
                    cursor: params["cursor"].as_str().map(str::to_owned),
                    limit,
                },
            )
            .map(|page| json!(page)),
        "get" => groups.get(required_id(&params)?).map(|view| json!(view)),
        "window" => groups
            .window(
                required_id(&params)?,
                params["beforeCursor"].as_str(),
                params["afterSeq"].as_u64(),
                limit.unwrap_or(30),
            )
            .map(|window| json!(window)),
        "create" => groups.create(parse(params)?),
        "update" => groups.update(parse(params)?),
        "archive" => groups.archive(parse(params)?),
        "newConversation" => {
            use peer_contract::{ExpectedRevision, GroupBoundary};
            let req: GroupBoundary = parse(params)?;
            match req.expected_revision {
                ExpectedRevision::Omitted => {
                    groups.append_boundary(peer_protocol::group_chat::AppendGroupBoundary {
                        group_chat_id: req.group_chat_id,
                        operation_id: req.operation_id,
                    })
                }
                ExpectedRevision::Null | ExpectedRevision::Invalid => return Err(invalid()),
                ExpectedRevision::Revision(expected_revision) => {
                    groups.new_conversation(peer_protocol::group_chat::ReviseGroupChat {
                        group_chat_id: req.group_chat_id,
                        operation_id: req.operation_id,
                        expected_revision,
                    })
                }
            }
        }
        "send" => groups.admit(parse(params)?),
        _ => return Err(RpcError::method_not_found(method)),
    };
    Ok(match result {
        Ok(mut value) => {
            value["ok"] = json!(true);
            value
        }
        Err(error) => rejected(&error),
    })
}

fn parse<T: DeserializeOwned>(params: Value) -> Result<T, RpcError> {
    serde_json::from_value(params).map_err(|_| invalid())
}

fn required_id(params: &Value) -> Result<&str, RpcError> {
    params["groupChatId"].as_str().ok_or_else(invalid)
}

fn invalid() -> RpcError {
    RpcError::invalid_params("Invalid group parameters")
}

fn rejected(error: &ProjectError) -> Value {
    let mut value = json!({"ok":false,"code":error.code});
    if error.code == "REVISION_CONFLICT" {
        value["revision"] = json!(error.detail.parse::<u64>().ok());
    } else if error.code == "INVALID_GROUP_MENTION" {
        value["message"] = json!(error.detail);
    }
    value
}

#[cfg(test)]
mod ordered_tests {
    use super::*;
    #[test]
    fn boundary_omitted_null_stale_and_current() {
        let home = tempfile::tempdir().unwrap();
        let groups = GroupChatOrchestrator::new(home.path());
        let id = "ddc0218a-07d8-40cf-8b50-47d2724b6101";
        let dir = home.path().join("group-chats").join(id);
        std::fs::create_dir_all(&dir).unwrap();
        let at = "2026-12-21T00:00:00Z";
        let meta = json!({"id":id,"title":"test","description":"","memberBotIds":["a","b"],"coordinatorBotId":"a","pinnedPageIds":[],"createdAt":at,"updatedAt":at,"archived":false,"revision":1});
        let event = json!({"groupId":id,"seq":1,"eventId":"event1","authorKind":"system","at":at,"type":"member_changed","payload":{"meta":meta}});
        std::fs::write(dir.join("events.jsonl"), format!("{event}\n")).unwrap();
        let call = |op: &str, rev: Option<Value>| {
            let mut params = json!({"groupChatId":id,"operationId":op});
            if let Some(value) = rev {
                params["expectedRevision"] = value
            }
            dispatch(&groups, "newConversation", params)
        };
        assert!(call("null", Some(Value::Null)).is_err());
        assert_eq!(
            call("stale", Some(json!(0))).unwrap()["code"],
            "REVISION_CONFLICT"
        );
        assert_eq!(call("current", Some(json!(1))).unwrap()["ok"], true);
        assert_eq!(call("omitted", None).unwrap()["ok"], true);
    }
}

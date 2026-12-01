//! Versioned local host Matter RPC. The caller cannot supply an actor,
//! workspace executor, evidence fact, or memory provenance.

use crate::{
    project_bot_live::ensure_lease_for_mutation, protocol::RpcError, server::ServerContext,
};
use peer_project_agent::{
    BotProfile, is_valid_workspace_id,
    matter::{
        Answer, Brief, ClaimSession, DetailPage, ListPage, MatterError, MatterService, Update,
        VERSION,
    },
};
use peer_store::matter::{MatterStoreError, MatterVersions};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

pub(crate) fn error(error: MatterError) -> Value {
    use MatterStoreError::*;
    let code = match error {
        MatterError::Rejected(code) => code,
        MatterError::Store(Schema { found, supported }) => {
            return json!({"ok":false,"version":VERSION,"code":"UNSUPPORTED_SCHEMA","found":found,"supported":supported});
        }
        MatterError::Store(RevisionConflict {
            revision,
            brief_revision,
        }) => {
            return json!({"ok":false,"version":VERSION,"code":"REVISION_CONFLICT","revision":revision,"briefRevision":brief_revision});
        }
        MatterError::Store(OperationConflict) => "OPERATION_CONFLICT",
        MatterError::Store(ErasurePending) => "MEMORY_ERASURE_PENDING",
        MatterError::Store(NotFound) => "NOT_FOUND",
        MatterError::Store(SessionOwned) => "SESSION_ALREADY_CLAIMED",
        MatterError::Store(Invalid) => "INVALID_INPUT",
        MatterError::Store(Unavailable) => "MATTER_UNAVAILABLE",
    };
    failure(code)
}

fn failure(code: &str) -> Value {
    json!({"ok":false,"version":VERSION,"code":code})
}

fn string<'a>(params: &'a Value, key: &str) -> Result<&'a str, MatterError> {
    params[key]
        .as_str()
        .ok_or(MatterError::Rejected("INVALID_INPUT"))
}

fn parse<T: DeserializeOwned>(params: &Value) -> Result<T, MatterError> {
    serde_json::from_value(params.clone()).map_err(|_| MatterError::Rejected("INVALID_INPUT"))
}

fn versions(params: &Value) -> Result<MatterVersions, MatterError> {
    let revision = params["revision"]
        .as_u64()
        .filter(|revision| *revision > 0)
        .ok_or(MatterError::Rejected("INVALID_INPUT"))?;
    let brief_revision = if params["briefRevision"].is_null() {
        None
    } else {
        Some(
            params["briefRevision"]
                .as_u64()
                .filter(|revision| *revision > 0)
                .ok_or(MatterError::Rejected("INVALID_INPUT"))?,
        )
    };
    Ok(MatterVersions {
        revision,
        brief_revision,
    })
}

pub(crate) fn handle(ctx: &ServerContext, method: &str, params: Value) -> Result<Value, RpcError> {
    let Some(workspace) = params["workspaceId"]
        .as_str()
        .filter(|id| is_valid_workspace_id(id))
    else {
        return Ok(failure("INVALID_WORKSPACE"));
    };
    if params.get("version").is_some() && params["version"].as_u64() != Some(u64::from(VERSION)) {
        return Ok(failure("UNSUPPORTED_VERSION"));
    }
    if params.get("actorKind").is_some() || params.get("role").is_some() {
        return Ok(failure("INVALID_INPUT"));
    }
    let host = ctx.project_host.host();
    if host.registry().get(workspace).ok().flatten().is_none()
        || host
            .profiles()
            .read(workspace)
            .filter(BotProfile::is_active)
            .is_none()
    {
        return Ok(failure("NOT_FOUND"));
    }
    let service = MatterService::new(&ctx.config.data_home);
    let read = || match method {
        "list" => {
            let page = if params["page"].is_null() {
                ListPage::default()
            } else {
                parse(&params["page"])?
            };
            service.list(workspace, &page)
        }
        "get" => {
            let page = if params["page"].is_null() {
                DetailPage::default()
            } else {
                parse(&params["page"])?
            };
            service.get(workspace, string(&params, "matterId")?, &page)
        }
        "export_markdown" => {
            let id = string(&params, "matterId")?;
            let markdown = service.export_matter_markdown(workspace, id)?;
            Ok(
                json!({"ok":true,"version":VERSION,"workspaceId":workspace,"matterId":id,"markdown":markdown}),
            )
        }
        _ => unreachable!("read methods are dispatched explicitly"),
    };
    if matches!(method, "list" | "get" | "export_markdown") {
        return Ok(read().unwrap_or_else(error));
    }
    if let Err(mut denied) = ensure_lease_for_mutation(ctx, workspace) {
        denied["version"] = json!(VERSION);
        return Ok(denied);
    }
    let mutate = || {
        let operation = string(&params, "operationId")?;
        let id = || string(&params, "matterId");
        match method {
            "create" => {
                service.create_user(workspace, operation, parse::<Brief>(&params["brief"])?)
            }
            "update" => service.update_user(
                host.supervisor(),
                workspace,
                operation,
                id()?,
                versions(&params)?,
                parse::<Update>(&params["patch"])?,
            ),
            "comment" => {
                service.comment_user(workspace, operation, id()?, string(&params, "body")?)
            }
            "answer_decision" => service.answer_user_decision(
                host.supervisor(),
                workspace,
                operation,
                id()?,
                versions(&params)?,
                parse::<Answer>(&params["answer"])?,
            ),
            "reopen" => service.reopen(
                workspace,
                operation,
                id()?,
                versions(&params)?,
                string(&params, "reason")?,
            ),
            "cancel" => service.cancel(
                workspace,
                operation,
                id()?,
                versions(&params)?,
                string(&params, "reason")?,
            ),
            "claim_session" => service.claim_legacy_session(
                host.supervisor(),
                workspace,
                operation,
                parse::<ClaimSession>(&params["claim"])?,
            ),
            _ => unreachable!("write methods are dispatched explicitly"),
        }
    };
    match mutate() {
        Ok(commit) => {
            if !commit.replay {
                ctx.project_host.emit_matter_changed(
                    workspace,
                    commit.receipt["matterId"].as_str().unwrap_or_default(),
                    commit.receipt["revision"].as_u64().unwrap_or_default(),
                );
                ctx.project_host.wake_workspace(workspace);
            }
            Ok(commit.receipt)
        }
        Err(err) => Ok(error(err)),
    }
}

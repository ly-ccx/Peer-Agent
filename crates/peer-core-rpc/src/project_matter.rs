//! Versioned local host Matter RPC. The caller cannot supply an actor,
//! workspace executor, evidence fact, or memory provenance.

use crate::{
    project_bot_live::ensure_lease_for_mutation, protocol::RpcError, server::ServerContext,
};
use peer_project_agent::{
    BotProfile, LeaseStatus, NativeProjectHost, is_valid_workspace_id,
    matter::{
        Answer, Brief, ClaimSession, DetailPage, ListPage, MatterError, MatterService, Update,
        VERSION,
    },
};
use peer_store::matter::{MatterCommit, MatterStoreError, MatterVersions};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

pub(crate) fn error(error: MatterError) -> Value {
    use MatterStoreError::*;
    let code = match error {
        MatterError::Rejected(code @ ("MATTER_EVIDENCE_REQUIRED" | "RUN_CLOSED")) => {
            return json!({"ok":false,"version":VERSION,"code":code,"recoverable":true});
        }
        MatterError::Rejected(code) => code,
        MatterError::RuntimeRejected(error) => {
            return json!({"ok":false,"version":VERSION,"code":error.code,
                "runtimeAdmission":serde_json::from_str::<Value>(&error.detail).ok()});
        }
        MatterError::ArtifactTooLarge {
            field,
            bytes,
            limit,
        } => {
            return json!({"ok":false,"version":VERSION,"code":"matter_artifact_too_large",
                "recoverable":true,"field":field,"bytes":bytes,"limit":limit});
        }
        MatterError::ClosingBlocked(blockers) => {
            return json!({"ok":false,"version":VERSION,"code":"MATTER_CLOSING_BLOCKED","closingBlockers":blockers});
        }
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
    Ok(dispatch(
        ctx.project_host.host(),
        method,
        params,
        |workspace| ensure_lease_for_mutation(ctx, workspace),
        |workspace, receipt| {
            ctx.project_host.emit_matter_changed(
                workspace,
                receipt["matterId"].as_str().unwrap_or_default(),
                receipt["revision"].as_u64().unwrap_or_default(),
            );
            ctx.project_host.wake_workspace(workspace);
        },
    ))
}

/// In-process adapter for the Native CLI host. Uses its existing writer identity
/// and the same parameter, authorization, and transaction logic as wire RPC.
pub fn request_local_project_matter(
    host: &NativeProjectHost,
    method: &str,
    params: Value,
) -> Value {
    let Some(method) = method.strip_prefix("project.matter.") else {
        return failure("INVALID_INPUT");
    };
    dispatch(
        host,
        method,
        params,
        |workspace| match host.ensure_lease(workspace) {
            Ok(LeaseStatus::Acquired { .. }) => Ok(()),
            Ok(LeaseStatus::HeldByOther(_)) => Err(failure("LEASE_HELD_BY_OTHER")),
            Err(err) => Err(failure(err.code)),
        },
        |_, _| {},
    )
}

fn dispatch(
    host: &NativeProjectHost,
    method: &str,
    params: Value,
    authorize: impl FnOnce(&str) -> Result<(), Value>,
    committed: impl FnOnce(&str, &Value),
) -> Value {
    let Some(workspace) = params["workspaceId"]
        .as_str()
        .filter(|id| is_valid_workspace_id(id))
    else {
        return failure("INVALID_WORKSPACE");
    };
    if params.get("version").is_some() && params["version"].as_u64() != Some(u64::from(VERSION)) {
        return failure("UNSUPPORTED_VERSION");
    }
    if params.get("actorKind").is_some() || params.get("role").is_some() {
        return failure("INVALID_INPUT");
    }
    if host.registry().get(workspace).ok().flatten().is_none()
        || host
            .profiles()
            .read(workspace)
            .filter(BotProfile::is_active)
            .is_none()
    {
        return failure("NOT_FOUND");
    }
    let service = MatterService::new(host.data_home());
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
        "resolve_deliverable" => service.resolve_deliverable(
            workspace,
            string(&params, "matterId")?,
            string(&params, "deliverableId")?,
        ),
        "read_artifact" => service.read_collaboration_artifact(
            workspace,
            string(&params, "matterId")?,
            string(&params, "relativePath")?,
            params["offset"].as_u64().unwrap_or(0),
            params["maxBytes"].as_u64().unwrap_or(65_536),
        ),
        "events" => service.collaboration_events(
            workspace,
            string(&params, "matterId")?,
            params["afterSeq"].as_i64().unwrap_or(0),
            params["limit"].as_u64().unwrap_or(50).clamp(1, 200) as u32,
        ),
        "export_markdown" => {
            let id = string(&params, "matterId")?;
            let markdown = service.export_matter_markdown(workspace, id)?;
            Ok(
                json!({"ok":true,"version":VERSION,"workspaceId":workspace,"matterId":id,"markdown":markdown}),
            )
        }
        _ => unreachable!("read methods are dispatched explicitly"),
    };
    if matches!(
        method,
        "list" | "get" | "export_markdown" | "resolve_deliverable" | "read_artifact" | "events"
    ) {
        return read().unwrap_or_else(error);
    }
    if let Err(mut denied) = authorize(workspace) {
        denied["version"] = json!(VERSION);
        return denied;
    }
    if method == "handoff_runtime_preview" {
        let preview = || {
            service.preview_runtime_handoff(
                host,
                workspace,
                string(&params, "matterId")?,
                &parse(&params["targetRuntime"])?,
            )
        };
        return preview().unwrap_or_else(error);
    }
    if method == "close_preview" {
        let preview = || service.preview_close(workspace, string(&params, "matterId")?);
        return preview().unwrap_or_else(error);
    }
    if method == "handoff_runtime" {
        let handoff = || {
            let preview_token: Option<String> = parse(&params["previewToken"])?;
            if preview_token.as_deref().is_some_and(|token| {
                token.len() != 64 || !token.bytes().all(|c| c.is_ascii_hexdigit())
            }) {
                return Err(MatterError::Rejected("HANDOFF_PREVIEW_STALE"));
            }
            service.handoff_runtime(
                host,
                workspace,
                string(&params, "matterId")?,
                peer_project_agent::matter::RuntimeHandoffInput {
                    target_runtime: parse(&params["targetRuntime"])?,
                    instruction: parse(&params["instruction"])?,
                    operation_id: parse(&params["operationId"])?,
                },
                preview_token.as_deref(),
            )
        };
        return match handoff() {
            Ok(commit) => {
                if !commit.replay {
                    committed(workspace, &commit.receipt);
                }
                commit.receipt
            }
            Err(err) => error(err),
        };
    }
    if method == "request_revision" {
        return match service.request_revision(workspace, &params) {
            Ok(value) => value,
            Err(err) => error(err),
        };
    }
    let mutate = || -> Result<MatterCommit, MatterError> {
        let by_decision_revision = method == "answer_decision" && params.get("inputId").is_some();
        let operation = if by_decision_revision {
            if ["operationId", "revision", "briefRevision"]
                .iter()
                .any(|key| params.get(key).is_some())
            {
                return Err(MatterError::Rejected("INVALID_INPUT"));
            }
            string(&params, "inputId")?
        } else {
            string(&params, "operationId")?
        };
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
                if by_decision_revision {
                    None
                } else {
                    Some(versions(&params)?)
                },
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
            "set_waiting" if params.get("waitingOn").is_some() => service.set_waiting_user(
                workspace,
                operation,
                id()?,
                versions(&params)?,
                parse(&params["waitingOn"])?,
            ),
            "link_external" => service.link_external_user(
                workspace,
                operation,
                id()?,
                versions(&params)?,
                parse(&params["link"])?,
            ),
            "close" | "force_close" => {
                let force = match params.get("force") {
                    Some(force) => force
                        .as_bool()
                        .ok_or(MatterError::Rejected("INVALID_INPUT"))?,
                    None => method == "force_close",
                };
                if method == "force_close" && !force {
                    return Err(MatterError::Rejected("INVALID_INPUT"));
                }
                service.close_user(
                    host.supervisor(),
                    workspace,
                    operation,
                    id()?,
                    versions(&params)?,
                    peer_project_agent::matter::CloseInput {
                        summary: parse(&params["summary"])?,
                        force,
                        force_reason: parse(&params["forceReason"])?,
                    },
                )
            }
            "claim_session" => service.claim_legacy_session(
                host.supervisor(),
                workspace,
                operation,
                parse::<ClaimSession>(&params["claim"])?,
            ),
            _ => Err(MatterError::Rejected("INVALID_INPUT")),
        }
    };
    match mutate() {
        Ok(commit) => {
            if !commit.replay {
                committed(workspace, &commit.receipt);
            }
            commit.receipt
        }
        Err(err) => error(err),
    }
}

#[cfg(test)]
mod collaboration_rpc {
    use super::request_local_project_matter;
    use peer_project_agent::{NativeProjectHost, matter::MatterService};
    use serde_json::json;

    #[test]
    fn read_artifact_events_and_revision_use_the_local_rpc() {
        let home = tempfile::tempdir().unwrap();
        let checkout = tempfile::tempdir().unwrap();
        let host = NativeProjectHost::new(home.path(), "rpc", Some(1)).unwrap();
        let (entry, _) = host.bind_workspace(checkout.path(), None).unwrap();
        let workspace = entry.workspace_id;
        let opened = MatterService::new(home.path())
            .matter_dispatch(
                &workspace,
                &json!({
                    "operationId": "op-rpc",
                    "title": "RPC",
                    "goal": "Prove the collaboration methods.",
                    "doneMeans": ["The artifact reads back."],
                    "specBody": "Full specification.\n",
                }),
            )
            .unwrap();
        let matter = opened["matterId"].as_str().unwrap();
        let artifact = request_local_project_matter(
            &host,
            "project.matter.read_artifact",
            json!({
                "workspaceId": workspace,
                "matterId": matter,
                "relativePath": "spec.md",
                "version": 1,
            }),
        );
        assert_eq!(artifact["ok"], true);
        assert!(
            artifact["text"]
                .as_str()
                .unwrap_or_default()
                .contains("Full specification")
        );
        let events = request_local_project_matter(
            &host,
            "project.matter.events",
            json!({"workspaceId": workspace, "matterId": matter, "version": 1}),
        );
        assert_eq!(events["ok"], true);
        assert!(
            events["events"]
                .as_array()
                .is_some_and(|rows| !rows.is_empty())
        );
        let before = request_local_project_matter(
            &host,
            "project.matter.get",
            json!({"workspaceId": workspace, "matterId": matter, "version": 1}),
        );
        let revision = before["matter"]["revision"].as_u64().unwrap();
        let revised = request_local_project_matter(
            &host,
            "project.matter.request_revision",
            json!({
                "workspaceId": workspace,
                "matterId": matter,
                "expectedRevision": revision,
                "body": "Tighten the acceptance check.",
                "mustFix": ["Name the failing check."],
                "operationId": "op-revise",
                "version": 1,
            }),
        );
        assert_eq!(revised["ok"], true, "{revised}");
        let detail = request_local_project_matter(
            &host,
            "project.matter.get",
            json!({"workspaceId": workspace, "matterId": matter, "version": 1}),
        );
        assert_eq!(detail["matter"]["lifecycleState"], "working");
        assert!(detail["matter"]["specArtifact"]["sha256"].is_string());
        assert!(detail["matter"]["latestSeq"].as_i64().unwrap_or(0) > 0);
    }
}

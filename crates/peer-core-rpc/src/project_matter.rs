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
        MatterError::Store(Busy) => "MATTER_BUSY",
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
    let control = ctx.control_format();
    if control {
        if !ctx.daemon_runtime() {
            return Ok(failure("DAEMON_REQUIRED"));
        }
        let Some(ws) = params["workspaceId"].as_str() else {
            return Ok(failure("INVALID_INPUT"));
        };
        let write = !matches!(
            method,
            "list"
                | "get"
                | "read_artifact"
                | "events"
                | "export_markdown"
                | "close_preview"
                | "handoff_runtime_preview"
        );
        if let Err(e) = crate::control::admission::authorize(ctx, ws, write) {
            return Ok(e);
        }
    }
    Ok(dispatch(
        control,
        ctx.project_host.host(),
        method,
        params,
        |workspace| ensure_lease_for_mutation(ctx, workspace),
        |workspace, receipt| {
            if method == "retry_finalization" {
                return ctx.project_host.finalization_claimed(workspace, receipt);
            }
            if method == "answer_decision" {
                ctx.project_host
                    .wake_after_answered_decision(workspace, receipt);
            }
            if let Some(mid) = receipt["matterId"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
            {
                ctx.project_host.emit_matter_changed(
                    workspace,
                    mid,
                    receipt["revision"].as_u64().unwrap_or_default(),
                );
            }
            ctx.project_host.emit_changed(vec![workspace.to_owned()]);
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
        false,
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

fn receipt(mut commit: MatterCommit, control: bool) -> Value {
    if control {
        commit.receipt["replayed"] = commit.replay.into();
    }
    commit.receipt
}

fn dispatch(
    control: bool,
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
            let id_owned;
            let matter_ref = if let Some(raw) = params["matterId"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                raw
            } else if let Some(num) = params["matterNumber"].as_u64().filter(|&n| n > 0) {
                id_owned = format!("#{num}");
                &id_owned
            } else {
                return Err(MatterError::Rejected("INVALID_INPUT"));
            };
            service.get(workspace, matter_ref, &page)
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
    // Control admission already checked the writer lease for mutations. Keep
    // the legacy lease policy (including previews) for the other adapters.
    if !control && let Err(mut denied) = authorize(workspace) {
        denied["version"] = json!(VERSION);
        return denied;
    }
    if matches!(method, "read_isolated_output" | "upgrade_request") {
        // These are local owner actions. Neither control clients nor model
        // capabilities can mint an approval by setting fields on their input.
        if control {
            return failure("OWNER_REQUIRED");
        }
        let action = || {
            if method == "read_isolated_output" {
                service.read_isolated_output(
                    host,
                    workspace,
                    string(&params, "matterId")?,
                    string(&params, "runId")?,
                    parse(&params["epoch"])?,
                )
            } else {
                service.upgrade_request(host, workspace, &params)
            }
        };
        return match action() {
            Ok(value) => {
                if value["runId"].is_string() && method == "upgrade_request" {
                    committed(workspace, &value)
                }
                value
            }
            Err(e) => error(e),
        };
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
            service.handoff_runtime_checked(
                host,
                workspace,
                string(&params, "matterId")?,
                peer_project_agent::matter::RuntimeHandoffInput {
                    target_runtime: parse(&params["targetRuntime"])?,
                    delivery_contract: params.get("deliveryContract").map(parse).transpose()?,
                    instruction: parse(&params["instruction"])?,
                    operation_id: parse(&params["operationId"])?,
                },
                preview_token.as_deref(),
                params
                    .get("revision")
                    .map(|_| versions(&params).map(|v| v.revision))
                    .transpose()?,
            )
        };
        return match handoff() {
            Ok(commit) => {
                if !commit.replay {
                    committed(workspace, &commit.receipt);
                }
                receipt(commit, control)
            }
            Err(err) => error(err),
        };
    }
    if method == "request_revision" {
        return match service.request_revision_with_supervisor(
            host.supervisor(),
            workspace,
            &params,
            host.holds_lease(workspace),
        ) {
            Ok(value) => {
                if !value["deduped"].as_bool().unwrap_or(false) {
                    committed(workspace, &value);
                }
                value
            }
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
                let brief = parse::<Brief>(&params["brief"])?;
                if params.get("specBody").is_some() {
                    service.create_with_spec(
                        workspace,
                        operation,
                        brief,
                        string(&params, "specBody")?,
                    )
                } else {
                    service.create_user(workspace, operation, brief)
                }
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
            "retry_finalization" if !control => host.retry_finalization(workspace, id()?, &params),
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
                let reconcile_unknown = match params.get("reconcileUnknown") {
                    Some(flag) => flag
                        .as_bool()
                        .ok_or(MatterError::Rejected("INVALID_INPUT"))?,
                    None => false,
                };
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
                        reconcile_unknown,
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
            receipt(commit, control)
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
        host.ensure_lease(&workspace).unwrap();
        let opened = MatterService::new(home.path())
            .matter_dispatch(
                &workspace,
                &json!({
                    "operationId": "op-rpc",
                    "title": "RPC",
                    "goal": "Prove the collaboration methods.",
                    "doneMeans": ["The artifact reads back."],
                    "deliveryContract":"research_report","specBody": "Full specification.\n",
                }),
            )
            .unwrap();
        let matter = opened["matterId"].as_str().unwrap();
        let artifact = request_local_project_matter(
            &host,
            peer_contract::registry::PROJECT_MATTER_READ_ARTIFACT,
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
            peer_contract::registry::PROJECT_MATTER_EVENTS,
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
            peer_contract::registry::PROJECT_MATTER_GET,
            json!({"workspaceId": workspace, "matterId": matter, "version": 1}),
        );
        let revision = before["matter"]["revision"].as_u64().unwrap();
        let revised = request_local_project_matter(
            &host,
            peer_contract::registry::PROJECT_MATTER_REQUEST_REVISION,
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
            peer_contract::registry::PROJECT_MATTER_GET,
            json!({"workspaceId": workspace, "matterId": matter, "version": 1}),
        );
        // Exercise the same response types as NSH against actual store-backed records.
        fn read<E: peer_contract::RpcEndpoint>(value: &serde_json::Value) -> E::Response {
            serde_json::from_value(value.clone())
                .unwrap_or_else(|err| panic!("{}: {err}", E::METHOD))
        }
        use peer_contract::registry as endpoints;
        assert!(
            read::<endpoints::ProjectMatterReadArtifact>(&artifact)
                .text
                .unwrap()
                .contains("Full specification")
        );
        assert!(
            !read::<endpoints::ProjectMatterEvents>(&events)
                .events
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            read::<endpoints::ProjectMatterGet>(&before)
                .matter
                .unwrap()
                .revision,
            Some(revision)
        );
        assert!(read::<endpoints::ProjectMatterRequestRevision>(&revised).ok);
        let matter = read::<endpoints::ProjectMatterGet>(&detail).matter.unwrap();
        assert_eq!(matter.lifecycle_state.as_deref(), Some("working"));
        assert_eq!(
            matter.spec_artifact.unwrap().sha256.as_deref(),
            detail["matter"]["specArtifact"]["sha256"].as_str()
        );
        assert_eq!(detail["matter"]["lifecycleState"], "working");
        assert!(detail["matter"]["specArtifact"]["sha256"].is_string());
        assert!(detail["matter"]["latestSeq"].as_i64().unwrap_or(0) > 0);
    }

    #[test]
    fn supervised_dispatch_revision_and_handoff_drive_the_real_session() {
        let home = tempfile::tempdir().unwrap();
        let checkout = tempfile::tempdir().unwrap();
        git_commit(checkout.path(), "README.md", "base\n");
        let host = NativeProjectHost::new(home.path(), "rpc", Some(1)).unwrap();
        let (entry, profile) = host
            .bind_workspace(checkout.path(), Some("Worker"))
            .unwrap();
        let workspace = entry.workspace_id.clone();
        host.ensure_lease(&workspace).unwrap();
        let parent = host.logical_main(&profile).unwrap();
        let service = MatterService::new(home.path());
        let anchors = vec!["anchor-1".to_owned()];
        let turn = peer_project_agent::matter::LiveDispatch {
            scope: &workspace,
            workspace: checkout.path(),
            conversation_id: &parent,
            anchors: &anchors,
            holds_lease: true,
        };
        let opened = service
            .dispatch_supervised(
                host.supervisor(),
                &turn,
                &json!({
                    "operationId": "op-live",
                    "title": "Start the worker",
                    "goal": "Prove the session is real.",
                    "doneMeans": ["The session is observable."],
                    "deliveryContract":"research_report","specBody": "UNIQUE_SPEC_SENTINEL_159\n",
                    "isolation": "none",
                }),
            )
            .unwrap_or_else(|error| panic!("dispatch failed: {error:?}"));
        let matter = opened["matterId"].as_str().unwrap().to_owned();
        let run = opened["runId"].as_str().unwrap().to_owned();
        let plan = host
            .supervisor()
            .find_plan_by_session(&workspace, &run)
            .expect("worker plan");
        let dumped = plan.to_string();
        assert!(!dumped.contains("UNIQUE_SPEC_SENTINEL_159"), "{dumped}");
        assert!(dumped.contains(opened["specArtifact"]["sha256"].as_str().unwrap()));
        let meta_path = home.path().join(format!(
            "project-runtime/matters/{matter}/runs/{run}/meta.json"
        ));
        let meta: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&meta_path).unwrap()).unwrap();
        assert_eq!(meta["sessionId"], run);
        assert_eq!(meta["runId"], run);
        assert!(
            meta["worktree"]
                .as_str()
                .is_some_and(|path| !path.is_empty())
        );
        assert!(meta["baseSha"].as_str().is_some_and(|sha| sha.len() == 40));
        let before = request_local_project_matter(
            &host,
            peer_contract::registry::PROJECT_MATTER_GET,
            json!({"workspaceId": workspace, "matterId": matter, "version": 1}),
        );
        let revision = before["matter"]["revision"].as_u64().unwrap();
        let seen = std::sync::Mutex::new(None);
        let revised = super::dispatch(
            false,
            &host,
            "request_revision",
            json!({
                "workspaceId": workspace,
                "matterId": matter,
                "expectedRevision": revision,
                "body": "Cover the empty path.",
                "mustFix": ["Name the failing check."],
                "operationId": "op-live-revise",
                "version": 1,
            }),
            |workspace| match host.ensure_lease(workspace) {
                Ok(_) => Ok(()),
                Err(error) => Err(json!({"code": error.code})),
            },
            |workspace, receipt| {
                *seen.lock().unwrap() = Some((workspace.to_owned(), receipt.clone()));
            },
        );
        assert_eq!(revised["ok"], true, "{revised}");
        let notified = seen.lock().unwrap().clone().expect("matter_changed");
        assert_eq!(notified.0, workspace);
        assert_eq!(notified.1["matterId"], matter);
        assert!(notified.1["revision"].as_u64().unwrap() > 0);
        let events = request_local_project_matter(
            &host,
            peer_contract::registry::PROJECT_MATTER_EVENTS,
            json!({"workspaceId": workspace, "matterId": matter, "version": 1}),
        );
        assert!(events["events"].as_array().unwrap().iter().any(|event| {
            event["kind"] == "revision_request"
                && event["authorRole"] == "owner"
                && event["authorId"] == "owner"
        }));
        let steered = host
            .supervisor()
            .find_plan_by_session(&workspace, &run)
            .unwrap();
        assert!(
            steered["delegationOrigin"]["pendingSteerSeq"]
                .as_u64()
                .unwrap_or(0)
                >= 1
        );
        let handed = service
            .handoff_supervised(
                host.supervisor(),
                &turn,
                &json!({"matterId": matter, "operationId": "op-live-handoff", "brief": "Next engine.\n"}),
            )
            .unwrap_or_else(|error| panic!("handoff failed: {error:?}"));
        let next = handed["runId"].as_str().unwrap();
        assert_ne!(next, run);
        assert!(
            host.supervisor()
                .find_plan_by_session(&workspace, next)
                .is_some()
        );
        let old = host
            .supervisor()
            .find_plan_by_session(&workspace, &run)
            .unwrap();
        assert_eq!(old["status"], "cancelled");
        let old_meta: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&meta_path).unwrap()).unwrap();
        assert_eq!(old_meta["closed"], true);
        let blocked = service
            .dispatch_supervised(
                host.supervisor(),
                &turn,
                &json!({
                    "operationId": "op-live-unknown",
                    "title": "Keep the unknown run",
                    "goal": "Refuse handoff.",
                    "doneMeans": ["The old run stays."],
                    "deliveryContract":"research_report","specBody": "Unknown outcome stays put.\n",
                    "isolation": "none",
                }),
            )
            .unwrap();
        let blocked_matter = blocked["matterId"].as_str().unwrap();
        let blocked_run = blocked["runId"].as_str().unwrap();
        let blocked_meta_path = home.path().join(format!(
            "project-runtime/matters/{blocked_matter}/runs/{blocked_run}/meta.json"
        ));
        let mut blocked_meta: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&blocked_meta_path).unwrap()).unwrap();
        blocked_meta["unknownOutcome"] = json!(true);
        std::fs::write(
            &blocked_meta_path,
            serde_json::to_string(&blocked_meta).unwrap(),
        )
        .unwrap();
        let refused = service.handoff_supervised(
            host.supervisor(),
            &turn,
            &json!({"matterId": blocked_matter, "operationId": "op-live-refuse", "brief": "Do not start.\n"}),
        );
        assert!(
            matches!(
                refused,
                Err(peer_project_agent::matter::MatterError::Rejected(
                    "HANDOFF_BLOCKED_UNKNOWN_OUTCOME"
                ))
            ),
            "{refused:?}"
        );
        let kept = host
            .supervisor()
            .find_plan_by_session(&workspace, blocked_run)
            .unwrap();
        assert_ne!(kept["status"], "cancelled");
    }

    fn git_commit(path: &std::path::Path, name: &str, body: &str) {
        let run = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(path)
                .args(args)
                .status()
                .unwrap();
            assert!(status.success());
        };
        if !path.join(".git").exists() {
            run(&["init"]);
            run(&["config", "user.email", "dev@example.com"]);
            run(&["config", "user.name", "Dev"]);
        }
        std::fs::write(path.join(name), body).unwrap();
        run(&["add", name]);
        run(&["commit", "-m", "base"]);
    }

    #[test]
    fn r46_matter_get_resolves_150_archived_matters_in_o1_by_hash_bare_number_and_matter_number() {
        let home = tempfile::tempdir().unwrap();
        let checkout = tempfile::tempdir().unwrap();
        let host = NativeProjectHost::new(home.path(), "rpc-o1", Some(1)).unwrap();
        let (entry, _) = host.bind_workspace(checkout.path(), None).unwrap();
        let workspace = entry.workspace_id;
        host.ensure_lease(&workspace).unwrap();
        let service = MatterService::new(home.path());

        let mut ids = Vec::with_capacity(150);
        for n in 1..=150u64 {
            if n % 25 == 0 {
                host.ensure_lease(&workspace).unwrap();
            }
            let created = service
                .matter_dispatch(
                    &workspace,
                    &json!({
                        "operationId": format!("op-arch-{n}"),
                        "title": format!("Archived Matter #{n}"),
                        "goal": format!("Goal #{n}"),
                        "doneMeans": ["Done"],
                        "deliveryContract": "research_report",
                        "specBody": format!("Spec body for #{n}\n"),
                    }),
                )
                .unwrap();
            let mid = created["matterId"].as_str().unwrap().to_owned();
            let rev = created["revision"].as_u64().unwrap_or(1);
            let brief_rev = created["briefRevision"].as_u64();
            // Cancel/archive every matter so all 150 sit in historical archive beyond 100-row list limits.
            service
                .cancel(
                    &workspace,
                    &format!("op-cancel-{n}"),
                    &mid,
                    peer_store::matter::MatterVersions {
                        revision: rev,
                        brief_revision: brief_rev,
                    },
                    "archive for O(1) test",
                )
                .unwrap();
            ids.push(mid);
        }

        // Direct O(1) lookup by `#1`, bare `"86"`, `matterNumber: 92`, `#150`, and canonical UUID.
        for (query, expected_num) in [
            (
                json!({"workspaceId": workspace, "matterId": "#1", "version": 1}),
                1u64,
            ),
            (
                json!({"workspaceId": workspace, "matterId": "86", "version": 1}),
                86u64,
            ),
            (
                json!({"workspaceId": workspace, "matterNumber": 92, "version": 1}),
                92u64,
            ),
            (
                json!({"workspaceId": workspace, "matterId": "#150", "version": 1}),
                150u64,
            ),
            (
                json!({"workspaceId": workspace, "matterId": ids[85], "version": 1}),
                86u64,
            ),
        ] {
            let res = request_local_project_matter(
                &host,
                peer_contract::registry::PROJECT_MATTER_GET,
                query.clone(),
            );
            assert_eq!(res["ok"], true, "query failed: {query} -> {res}");
            assert_eq!(
                res["matter"]["number"].as_u64(),
                Some(expected_num),
                "{res}"
            );
            assert_eq!(
                res["matter"]["matterId"].as_str(),
                Some(ids[(expected_num - 1) as usize].as_str()),
                "{res}"
            );
        }
    }
}

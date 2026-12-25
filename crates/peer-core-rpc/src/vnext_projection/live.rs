use super::*;
use crate::{protocol::RpcError, server::ServerContext};
use peer_project_agent::{BotListItem, is_valid_workspace_id, quiet_feed::QuietFeedProjector};
use peer_store::matter::MATTER_DATABASE;

fn map_kernel_error(error: peer_store::matter::v10::Error) -> RpcError {
    match error {
        peer_store::matter::v10::Error::Version(version @ 0..=9) => RpcError {
            data: Some(json!({"code":"offline_cutover_required","userVersion":version})),
            ..RpcError::internal_error("offline_cutover_required")
        },
        _ => RpcError::internal_error("Projection unavailable"),
    }
}

fn open_kernel(ctx: &ServerContext) -> Result<MatterKernelV10, RpcError> {
    MatterKernelV10::open_live(&ctx.config.data_home).map_err(map_kernel_error)
}

/// Independent SQLite WAL read-only connection for non-mutating projection and
/// history queries: skips `TEMP TRIGGER` installation and write-path contention
/// so concurrent readers never stall behind active writers (r45f Layer 4).
fn open_kernel_readonly(ctx: &ServerContext) -> Result<MatterKernelV10, RpcError> {
    MatterKernelV10::open_live_readonly(&ctx.config.data_home).map_err(map_kernel_error)
}

pub(crate) fn attach(ctx: &ServerContext, items: &mut [BotListItem]) -> Result<(), RpcError> {
    // An empty projection can mean that every registration failed because
    // the shared kernel needs offline cutover. Never turn that global
    // failure into an apparently successful empty list.
    if !ctx.config.data_home.join(MATTER_DATABASE).is_file()
        || (!items.is_empty()
            && !items
                .iter()
                .any(|i| i.bot_id.is_some() && i.logical_conversation_id.is_none()))
    {
        return Ok(());
    }
    if let Ok(actor) = peer_store::matter::v10::actor_for(&ctx.config.data_home) {
        let mut all_resolved = true;
        for item in items.iter_mut() {
            if item.logical_conversation_id.is_none()
                && let Some(bot) = &item.bot_id
            {
                match actor.read_logical_for_bot(&item.workspace_id, bot) {
                    Ok(found) => item.logical_conversation_id = found,
                    Err(_) => {
                        all_resolved = false;
                        break;
                    }
                }
            }
        }
        if all_resolved {
            return Ok(());
        }
    }
    let kernel = open_kernel_readonly(ctx)?;
    for item in items {
        if item.logical_conversation_id.is_none()
            && let Some(bot) = &item.bot_id
        {
            item.logical_conversation_id = kernel
                .logical_for_bot(&item.workspace_id, bot)
                .map_err(|_| RpcError::internal_error("Projection unavailable"))?;
        }
    }
    Ok(())
}

pub(crate) fn read(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let q: <peer_contract::registry::ProjectBotReadProjectionV1 as peer_contract::RpcEndpoint>::Request = serde_json::from_value(params)
        .map_err(|_| RpcError::invalid_params("Invalid projection request"))?;
    if !is_valid_workspace_id(&q.workspace_id)
        || q.locale.trim().is_empty()
        || !(1..=512).contains(&q.limit)
    {
        return Err(RpcError::invalid_params("Invalid projection request"));
    }
    super::ordered::read(ctx, q)
}
pub(super) fn snapshot(
    ctx: &ServerContext,
    q: &ReadProjectionV1Request,
) -> Result<ReadProjectionV1Response, RpcError> {
    authorized_readonly(
        ctx,
        &q.workspace_id,
        &q.bot_id,
        &q.logical_conversation_id,
        |k, main| {
            let projector = QuietFeedProjector {
                data_home: &ctx.config.data_home,
                host: ctx.project_host.host(),
                workspace_id: main.workspace,
            };
            let result = projector
                .projection_feeds(
                    k,
                    main,
                    if q.cursor.is_some() {
                        q.limit.saturating_mul(2) as usize
                    } else {
                        q.limit as usize
                    },
                )
                .and_then(|feeds| projection::read(k, main, q, feeds))
                .map_err(|e| match e {
                    VNextError::PermissionDenied => denied(),
                    VNextError::Incompatible => RpcError {
                        code: -32010,
                        message: "Incompatible projection".into(),
                        data: Some(json!({"code":"UPGRADE_REQUIRED"})),
                    },
                    _ => RpcError::internal_error("Projection unavailable"),
                })?;
            Ok(result)
        },
    )
}

fn denied() -> RpcError {
    RpcError {
        code: -32003,
        message: "Permission denied".into(),
        data: Some(json!({"code":"PermissionDenied"})),
    }
}
fn authorized<T>(
    ctx: &ServerContext,
    workspace: &str,
    bot_id: &str,
    logical: &str,
    call: impl FnOnce(&mut MatterKernelV10, Main<'_>) -> Result<T, RpcError>,
) -> Result<T, RpcError> {
    authorized_with(ctx, workspace, bot_id, logical, open_kernel, call)
}

fn authorized_readonly<T>(
    ctx: &ServerContext,
    workspace: &str,
    bot_id: &str,
    logical: &str,
    call: impl FnOnce(&mut MatterKernelV10, Main<'_>) -> Result<T, RpcError>,
) -> Result<T, RpcError> {
    authorized_with(ctx, workspace, bot_id, logical, open_kernel_readonly, call)
}

fn authorized_with<T>(
    ctx: &ServerContext,
    workspace: &str,
    bot_id: &str,
    logical: &str,
    opener: fn(&ServerContext) -> Result<MatterKernelV10, RpcError>,
    call: impl FnOnce(&mut MatterKernelV10, Main<'_>) -> Result<T, RpcError>,
) -> Result<T, RpcError> {
    if !is_valid_workspace_id(workspace) {
        return Err(RpcError::invalid_params("Invalid workspace"));
    }
    let host = ctx.project_host.host();
    let profile = host
        .profiles()
        .read(workspace)
        .filter(|p| p.is_active() && p.workspace_id == workspace)
        .ok_or_else(denied)?;
    let bot = profile
        .registration_id
        .as_deref()
        .filter(|b| *b == bot_id)
        .ok_or_else(denied)?;
    let home = &ctx.config.data_home;
    if !home.join(MATTER_DATABASE).is_file() {
        return Err(denied());
    }
    let mut k = opener(ctx)?;
    let l = k
        .logical_for_bot(&profile.workspace_id, bot)
        .map_err(|_| RpcError::internal_error("Projection unavailable"))?
        .filter(|l| *l == logical)
        .ok_or_else(denied)?;
    let main = Main {
        workspace: &profile.workspace_id,
        bot,
        logical: &l,
    };
    let value = call(&mut k, main)?;
    if !host
        .profiles()
        .read(main.workspace)
        .is_some_and(|p| p.is_active() && p.registration_id.as_deref() == Some(bot))
    {
        return Err(denied());
    }
    Ok(value)
}

fn required<'a>(params: &'a Value, key: &str) -> Result<&'a str, RpcError> {
    params[key]
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 512)
        .ok_or_else(|| RpcError::invalid_params(format!("Invalid {key}")))
}
pub(crate) fn history(ctx: &ServerContext, p: Value, archive: bool) -> Result<Value, RpcError> {
    use peer_store::matter::v10::{
        LegacyAnchorResolution as Anchor, legacy_archive::LegacyArchiveReader,
    };
    authorized_readonly(
        ctx,
        required(&p, "workspaceId")?,
        required(&p, "botId")?,
        required(&p, "logicalConversationId")?,
        |k, main| {
            let missing = || RpcError {
                code: -32004,
                message: "Historical source unavailable".into(),
                data: Some(json!({"code":"HistoricalSourceUnavailable"})),
            };
            if archive {
                let cursor = p
                    .get("cursor")
                    .map(|_| required(&p, "cursor"))
                    .transpose()?;
                let limit = p.get("limit").map_or(Ok(50), |v| {
                    v.as_u64()
                        .filter(|n| (1..=200).contains(n))
                        .ok_or_else(|| RpcError::invalid_params("Invalid limit"))
                })?;
                let reader = LegacyArchiveReader::open_read_only(
                    &ctx.config.data_home.join("project-runtime/legacy_archive"),
                )
                .map_err(|_| missing())?;
                let message = p
                    .get("messageId")
                    .map(|_| required(&p, "messageId"))
                    .transpose()?;
                let page = projection::read_archived_matter(
                    &reader,
                    main,
                    required(&p, "matterId")?,
                    message,
                    cursor,
                    limit as usize,
                )
                .map_err(|e| match e {
                    VNextError::PermissionDenied => RpcError {
                        code: -32003,
                        message: "Permission denied".into(),
                        data: Some(json!({"code":"PermissionDenied"})),
                    },
                    VNextError::Incompatible => RpcError::invalid_params("Invalid archive page"),
                    _ => missing(),
                })?;
                return Ok(
                    json!({"messages":page.messages,"nextCursor":page.next_cursor.map(|n| n.to_string())}),
                );
            }
            let ordinal = p
                .get("originalOrdinal")
                .map(|v| {
                    v.as_i64()
                        .filter(|n| *n >= 0)
                        .ok_or_else(|| RpcError::invalid_params("Invalid ordinal"))
                })
                .transpose()?;
            match projection::resolve_legacy_deep_link(
                k,
                main,
                required(&p, "sourceConversationId")?,
                required(&p, "messageId")?,
                ordinal,
            )
            .map_err(|_| missing())?
            {
                Anchor::Resolved {
                    logical_conversation_id,
                    seq,
                    deterministic_message_id,
                    segment_no,
                    source_provenance,
                } => Ok(
                    json!({"logicalConversationId":logical_conversation_id,"seq":seq,"messageId":deterministic_message_id,"segmentNo":segment_no,"sourceProvenance":source_provenance}),
                ),
                Anchor::NotFound => Err(missing()),
                Anchor::QuarantinedUnknown => Err(RpcError {
                    code: -32009,
                    message: "Unverified source".into(),
                    data: Some(json!({"code":"QuarantinedUnknown"})),
                }),
            }
        },
    )
}

pub(crate) fn action(ctx: &ServerContext, p: Value, kind: &str) -> Result<Value, RpcError> {
    use peer_project_agent::vnext::actions;
    let q: actions::Command = serde_json::from_value(p)
        .map_err(|_| RpcError::invalid_params("Invalid projection action"))?;
    let mut result = authorized(
        ctx,
        &q.workspace_id,
        &q.bot_id,
        &q.logical_conversation_id,
        |k, main| {
            // The first owner write after startup can take over an expired lease or
            // race timeline delivery. Re-read the authorized projection once, keeping
            // the original attempt, version and operation key. Never retry transport
            // errors, unproven outcomes or a user's input.
            let apply = |k: &mut MatterKernelV10| {
                actions::execute(ctx.project_host.host(), k, main, kind, &q)
            };
            let result = match apply(k) {
                Err(VNextError::StaleEpoch | VNextError::Conflict)
                    if kind == "confirm_skip_unknown" =>
                {
                    apply(k)
                }
                other => other,
            };
            let mut value = result.map_err(|e| match e {
                VNextError::PermissionDenied => denied(),
                VNextError::Incompatible => RpcError::invalid_params("Invalid projection action"),
                VNextError::Conflict | VNextError::StaleEpoch => RpcError {
                    code: -32009,
                    message: "Stale action".into(),
                    data: Some(json!({"code":"VERSION_CONFLICT"})),
                },
                _ => RpcError::internal_error("Action unavailable"),
            })?;
            // Single-hop decision commit receipt (ADR 171 §2): attach the latest
            // gate status, affected matter summary, updated actions, and monotonic
            // projectionSeq in the SAME response so the client never triggers a
            // follow-up serial readProjectionV1 / matter.list / matter.get waterfall.
            if kind == "decision_gate"
                && value["status"] == "committed"
                && let Some(gate_id) = value["receipt"].as_str().map(str::to_owned)
            {
                let req = ReadProjectionV1Request {
                    workspace_id: q.workspace_id.clone(),
                    bot_id: q.bot_id.clone(),
                    logical_conversation_id: q.logical_conversation_id.clone(),
                    after_seq: None,
                    cursor: None,
                    limit: 50,
                    locale: "zh".into(),
                };
                if let Ok(updated) = projection::read(k, main, &req, vec![]) {
                    let seq = updated.snapshot_seq;
                    let gate_matter_id = k
                        .read_bot_projection_snapshot_with_options(
                            main.workspace,
                            main.bot,
                            main.logical,
                            None,
                            peer_store::matter::v10::ProjectionSnapshotOptions::for_read_projection_v1(),
                        )
                        .ok()
                        .and_then(|snap| {
                            snap.gates
                                .into_iter()
                                .find(|g| g.gate_id == gate_id)
                                .map(|g| g.matter_id)
                        });
                    let summary = updated.items.iter().find(|it| {
                        gate_matter_id.as_deref() == Some(it.matter_id.as_str())
                            || it
                                .action_ids
                                .iter()
                                .any(|aid| aid == &q.action_id || aid.contains(&gate_id))
                    });
                    let matter_id = gate_matter_id
                        .or_else(|| summary.map(|it| it.matter_id.clone()))
                        .unwrap_or_default();
                    let delta = peer_protocol::ordered_delta::OrderedDeltaEnvelope {
                        seq,
                        event: peer_protocol::ordered_delta::OrderedDeltaEvent::GateAnswered {
                            ws: q.workspace_id.clone(),
                            matter_id: matter_id.clone(),
                            gate_id: gate_id.clone(),
                            version: q.expected_version.saturating_add(1) as u64,
                        },
                    };
                    value["projectionSeq"] = json!(seq);
                    value["gate"] = json!({
                        "gateId": gate_id,
                        "matterId": matter_id,
                        "status": "answered",
                        "version": q.expected_version.saturating_add(1),
                    });
                    if let Some(it) = summary {
                        value["matterSummary"] = json!(it);
                    }
                    value["actions"] = json!(updated.actions);
                    value["delta"] = json!(delta);
                }
            }
            Ok(value)
        },
    )?;
    if result["status"] == "committed" {
        if kind == "reconcile" && q.confirmed == Some(true) {
            // The current result is durable. A full ordered projection can
            // include hundreds of unrelated timeline rows. Refresh via the
            // ordinary matter + conversation invalidations off the click path.
            if let Some(matter) = q.action_id.strip_prefix("reconcile-") {
                ctx.project_host.emit_matter_changed(
                    &q.workspace_id,
                    matter,
                    q.expected_version.saturating_add(1) as u64,
                );
            }
        } else if matches!(kind, "confirm_skip_unknown" | "reconcile") {
            let req = ReadProjectionV1Request {
                workspace_id: q.workspace_id.clone(),
                bot_id: q.bot_id.clone(),
                logical_conversation_id: q.logical_conversation_id.clone(),
                after_seq: None,
                cursor: None,
                limit: 50,
                locale: "zh".into(),
            };
            if let Ok(updated) = super::ordered::recovery_snapshot(ctx, &req) {
                result["projection"] = json!(updated);
            }
        }
        if kind == "decision_gate"
            && let Some(gate_id) = result["receipt"].as_str()
        {
            ctx.project_host
                .wake_after_answered_gate(&q.workspace_id, gate_id);
        }
        ctx.project_host
            .emit_conversation_changed(&q.workspace_id, Some(&q.logical_conversation_id));
        // Both bound and ordinary retries are Input jobs on the due reactor.
        ctx.project_host.emit_changed(vec![q.workspace_id]);
    }
    Ok(result)
}

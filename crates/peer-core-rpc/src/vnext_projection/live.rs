use super::*;
use crate::{protocol::RpcError, server::ServerContext};
use peer_project_agent::{BotListItem, is_valid_workspace_id, quiet_feed::QuietFeedProjector};
use peer_store::matter::MATTER_DATABASE;

pub(crate) fn attach(ctx: &ServerContext, items: &mut [BotListItem]) -> Result<(), RpcError> {
    if !items.iter().any(|i| i.bot_id.is_some())
        || !ctx.config.data_home.join(MATTER_DATABASE).is_file()
    {
        return Ok(());
    }
    let kernel = match MatterKernelV10::open_live(&ctx.config.data_home) {
        Ok(k) => k,
        Err(peer_store::matter::v10::Error::Version(0..=9)) => {
            return Err(RpcError::internal_error("offline_cutover_required"));
        }
        Err(_) => return Err(RpcError::internal_error("Projection unavailable")),
    };
    for item in items {
        if let Some(bot) = &item.bot_id {
            item.logical_conversation_id = kernel
                .logical_for_bot(&item.workspace_id, bot)
                .map_err(|_| RpcError::internal_error("Projection unavailable"))?;
        }
    }
    Ok(())
}

pub(crate) fn read(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let q: ReadProjectionV1Request = serde_json::from_value(params)
        .map_err(|_| RpcError::invalid_params("Invalid projection request"))?;
    if !is_valid_workspace_id(&q.workspace_id)
        || q.locale.trim().is_empty()
        || !(1..=512).contains(&q.limit)
    {
        return Err(RpcError::invalid_params("Invalid projection request"));
    }
    authorized(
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
                .projection_feeds(k, main)
                .and_then(|feeds| projection::read(k, main, &q, feeds))
                .map_err(|e| match e {
                    VNextError::PermissionDenied => denied(),
                    VNextError::Incompatible => RpcError {
                        code: -32010,
                        message: "Incompatible projection".into(),
                        data: Some(json!({"code":"UPGRADE_REQUIRED"})),
                    },
                    _ => RpcError::internal_error("Projection unavailable"),
                })?;
            Ok(json!(result))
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
fn authorized(
    ctx: &ServerContext,
    workspace: &str,
    bot_id: &str,
    logical: &str,
    call: impl FnOnce(&mut MatterKernelV10, Main<'_>) -> Result<Value, RpcError>,
) -> Result<Value, RpcError> {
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
    let mut k = MatterKernelV10::open_live(home)
        .map_err(|_| RpcError::internal_error("Projection unavailable"))?;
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
    authorized(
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
                )
                .map_err(|e| match e {
                    VNextError::PermissionDenied => RpcError {
                        code: -32003,
                        message: "Permission denied".into(),
                        data: Some(json!({"code":"PermissionDenied"})),
                    },
                    _ => missing(),
                })?;
                return Ok(json!({"messages":page.messages,"nextCursor":page.next_cursor}));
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
    authorized(
        ctx,
        &q.workspace_id,
        &q.bot_id,
        &q.logical_conversation_id,
        |k, main| {
            actions::execute(ctx.project_host.host(), k, main, kind, &q).map_err(|e| match e {
                VNextError::PermissionDenied => denied(),
                VNextError::Incompatible => RpcError::invalid_params("Invalid projection action"),
                VNextError::Conflict | VNextError::StaleEpoch => RpcError {
                    code: -32009,
                    message: "Stale action".into(),
                    data: Some(json!({"code":"VERSION_CONFLICT"})),
                },
                _ => RpcError::internal_error("Action unavailable"),
            })
        },
    )
}

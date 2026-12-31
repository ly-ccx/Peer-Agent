//! Original material remains bound to its scoped desktop input. The legacy
//! inline image shape and the typed envelope share one queue and one writer.
use super::{Duration, RpcError, ServerContext, Value, json, submit_input_error_code};

// Only a negotiated desktop main chat owns these originals. Legacy callers
// with a dedicated reply/attachment path must keep that path intact.
pub(super) fn needs_desktop_original(surface: &str, params: &Value) -> bool {
    cfg!(all(
        feature = "local-daily",
        not(feature = "local-acceptance")
    )) && surface == "desktop"
        && params["attachments"].as_array().is_some_and(|items| {
            items.iter().any(|item| {
                item["kind"] != "image"
                    || item.get("draftBlobDigest").is_some()
                    || item.get("blobDigest").is_some()
            })
        })
}

pub(super) fn desktop_original(
    ctx: &ServerContext,
    params: &Value,
) -> Result<Option<peer_contract::worker_delivery::MainChatOriginal>, RpcError> {
    use peer_contract::{
        delivery_receipt::ScopedInputRequest,
        worker_delivery::{MainChatOriginal, WorkerDeliveryTargetKind},
    };
    if !cfg!(all(
        feature = "local-daily",
        not(feature = "local-acceptance")
    )) || !ctx.input_negotiated()
        || !peer_protocol::delivery_receipt::valid_input(params)
        || !ctx
            .project_host
            .host()
            .supervisor()
            .uses_scoped_queue(WorkerDeliveryTargetKind::MainChat)
            .map_err(|_| RpcError::internal_error("DELIVERY_UNCONFIRMED"))?
    {
        return Ok(None);
    }
    let Ok(req) = serde_json::from_value::<ScopedInputRequest>(params.clone()) else {
        return Ok(None);
    };
    if req.input.runtime_override.is_some() || req.input.answer_to.is_some() {
        return Ok(None);
    }
    Ok(Some(MainChatOriginal {
        quote_refs: req.input.quote_refs,
        attachments: req.input.attachments,
    }))
}

// Legacy tray encoding is restricted to complete inline images.
pub(super) fn queue_material_complete(
    params: &Value,
    parts: &[peer_contract::worker_delivery::QueuedAttachmentMeta],
) -> bool {
    let originals = params["attachments"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    originals.len() == parts.len()
        && peer_project_agent::supervisor::delivery::complete_main_images(parts)
        && originals.iter().zip(parts).all(|(original, part)| {
            serde_json::to_value(part).is_ok_and(|encoded| encoded == *original)
        })
}

/// A lost reply followed by disappearance of the material is not a
/// fresh refusal. Keep the original operation pending for reconciliation.
pub(super) fn unavailable(
    ctx: &ServerContext,
    params: &Value,
    code: &'static str,
) -> Result<Value, RpcError> {
    use peer_store::matter::v10::actor::send_record::{read_original_attempt, read_queue_answer};
    let pending = || RpcError::internal_error("DELIVERY_UNCONFIRMED");
    let field = |name: &str| params[name].as_str().ok_or_else(pending);
    let ws = field("workspaceId")?;
    let registration = field("registrationId")?;
    let logical = field("conversationId")?;
    let input_id = field("inputId")?;
    let host = ctx.project_host.host();
    let deadline = peer_store::ReadDeadline::after(Duration::from_secs(5));
    let current = || {
        host.profiles()
            .read_strict_with_revision(ws)
            .ok()?
            .and_then(|(profile, revision)| {
                (ctx.input_negotiated()
                    && profile.is_active()
                    && profile.workspace_id == ws
                    && profile.registration_id.as_deref() == Some(registration))
                .then_some(revision)
            })
    };
    let before = current().ok_or_else(pending)?;
    if read_queue_answer(
        host.data_home(),
        ws.into(),
        registration.into(),
        logical.into(),
        input_id.into(),
        deadline,
    )
    .map_err(|_| pending())?
    .is_some()
        || read_original_attempt(
            host.data_home(),
            ws.into(),
            registration.into(),
            logical.into(),
            input_id.into(),
            deadline,
        )
        .map_err(|_| pending())?
        .is_some()
        || current().as_ref() != Some(&before)
    {
        return Err(pending());
    }
    Ok(json!({"ok":false,"inputId":input_id,"code":submit_input_error_code(code)}))
}

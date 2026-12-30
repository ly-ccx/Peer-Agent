//! Connection negotiation selects a decoder only. The active local profile
//! and immutable admission must separately agree before disclosing any fact.
use crate::{protocol::RpcError, server::ServerContext};
use peer_contract::delivery_receipt::{
    AdmissionEvidence, AdmissionReceipt, OriginalMethod, QueueObservation,
};
use peer_store::matter::v10::actor::send_record::read_original_attempt;
use serde_json::Value;

pub(crate) fn read(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let original = peer_protocol::delivery_receipt::request(&params)
        .ok_or_else(|| RpcError::invalid_params("INVALID_RECEIPT_QUERY"))?;
    if !ctx.receipt_negotiated() {
        return Err(RpcError::invalid_params("UPGRADE_REQUIRED"));
    }
    let host = ctx.project_host.host();
    let authorized = || {
        if !ctx.receipt_negotiated() || peer_store::ReadDeadline::expired() {
            return None;
        }
        let (p, revision) = host
            .profiles()
            .read_strict_with_revision(&original.workspace_id)
            .ok()??;
        (p.is_active()
            && p.workspace_id == original.workspace_id
            && p.registration_id.as_ref() == Some(&original.registration_id))
        .then_some(revision)
    };
    let evidence = (|| {
        // The legacy mutable worker ticket lacks original principal/registration
        // continuity. Never answer from its current mode or reconstruct a count.
        if original.method != OriginalMethod::Input {
            return None;
        }
        let before = authorized()?;
        let attempt_id = read_original_attempt(
            host.data_home(),
            original.workspace_id.clone(),
            original.registration_id.clone(),
            original.target_id.clone(),
            original.operation_id.clone(),
            peer_store::ReadDeadline::after(std::time::Duration::from_secs(5)),
        )
        .ok()??;
        if authorized()? != before || peer_store::ReadDeadline::expired() {
            return None;
        }
        Some(AdmissionEvidence::Recorded {
            attempt_id,
            // Only a separately authorized queue read can speak for the tray.
            current: QueueObservation::Unknown,
        })
    })()
    .unwrap_or(AdmissionEvidence::Unconfirmed);
    serde_json::to_value(AdmissionReceipt { original, evidence })
        .map_err(|_| RpcError::internal_error("RECEIPT_UNAVAILABLE"))
}

#[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
mod followup;
#[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
pub(crate) use followup::FollowupOffer;
#[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
pub(crate) mod tray;
#[cfg(feature = "local-acceptance")]
pub(crate) use followup::{
    queue_followup, queue_standalone, read_followup, read_plan, read_standalone,
};

#[cfg(all(
    feature = "local-daily",
    target_os = "macos",
    not(feature = "local-acceptance")
))]
pub(crate) mod continuation;

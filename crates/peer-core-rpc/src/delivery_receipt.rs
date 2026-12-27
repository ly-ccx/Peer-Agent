//! Connection negotiation selects a decoder only. The active local profile
//! and immutable admission must separately agree before disclosing any fact.
use crate::{protocol::RpcError, server::ServerContext};
use peer_contract::delivery_receipt::{
    AdmissionEvidence, AdmissionReceipt, OriginalMethod, QueueObservation,
};
use peer_store::matter::v10::actor::send_record::read_desktop_admission;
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
        let (p, revision) = host.profiles().read_strict_with_revision(&original.workspace_id).ok()??;
        (p.is_active() && p.workspace_id == original.workspace_id && p.registration_id.as_ref() == Some(&original.registration_id))
            .then_some(revision)
    };
    let evidence = (|| {
        // The legacy mutable worker ticket lacks original principal/registration
        // continuity. Never answer from its current mode or reconstruct a count.
        if original.method != OriginalMethod::Input {
            return None;
        }
        let before = authorized()?;
        let admission = read_desktop_admission(
            host.data_home(), original.workspace_id.clone(), original.registration_id.clone(),
            original.target_id.clone(), original.operation_id.clone(),
            peer_store::ReadDeadline::after(std::time::Duration::from_secs(5)),
        ).ok()??;
        if authorized()? != before || peer_store::ReadDeadline::expired() {
            return None;
        }
        Some(AdmissionEvidence::Recorded {
            attempt_id: admission.attempt_id,
            current: admission.current.map_or(QueueObservation::Unknown, |m| QueueObservation::Complete {
                state_revision: m.state_revision.to_string(),
                queued: m.queued,
            }),
        })
    })().unwrap_or(AdmissionEvidence::Unconfirmed);
    serde_json::to_value(AdmissionReceipt { original, evidence })
        .map_err(|_| RpcError::internal_error("RECEIPT_UNAVAILABLE"))
}

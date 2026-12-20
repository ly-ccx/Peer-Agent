use crate::{DeviceGrant, Error, HardwareKeyStore, HostSession, Result, pairing::encode, valid_id};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RiskLevel {
    Low,
    Medium,
    High,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ApprovalDecision {
    AllowOnce,
    AllowWorkspace,
    Deny,
}

impl From<ApprovalDecision> for peer_protocol::vault::BotApprovalDecision {
    fn from(decision: ApprovalDecision) -> Self {
        match decision {
            ApprovalDecision::AllowOnce => Self::AllowOnce,
            ApprovalDecision::AllowWorkspace => Self::AllowAlways,
            ApprovalDecision::Deny => Self::Deny,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApprovalTicket {
    pub approval_ticket_id: String,
    pub param_hash: [u8; 32],
    pub risk_level: RiskLevel,
    pub eligible_for_standing_grant: bool,
    pub expires_at_ms: u64,
    /// High-risk tickets contain a safe summary; the full action stays on the host.
    pub summary: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BiometricAttestation {
    pub ticket_id: String,
    pub param_hash: [u8; 32],
    pub device_id: String,
    pub signature: Vec<u8>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApprovalSubmission {
    pub approval_ticket_id: String,
    pub param_hash: [u8; 32],
    pub decision: ApprovalDecision,
    pub biometric_attestation: Option<BiometricAttestation>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "status",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ApprovalReceipt {
    Resolved {
        resolved_by: String,
        resolved_at_ms: u64,
    },
    AlreadyResolved {
        resolved_by: String,
        resolved_at_ms: u64,
    },
}

fn biometric_challenge(grant: &DeviceGrant, ticket: &ApprovalTicket) -> Result<Vec<u8>> {
    encode(&(
        "peer.approval-biometric.v1",
        grant.host_id(),
        grant.id(),
        &ticket.approval_ticket_id,
        ticket.param_hash,
        grant.device_id(),
    ))
}

pub async fn attest_approval(
    grant: &DeviceGrant,
    ticket: &ApprovalTicket,
    key_store: &dyn HardwareKeyStore,
) -> Result<BiometricAttestation> {
    let key = grant.biometric_key().ok_or(Error::Authentication)?;
    let challenge = biometric_challenge(grant, ticket)?;
    let signature = key_store.sign_with_biometrics(&challenge).await?;
    key.verify(&challenge, &signature)?;
    Ok(BiometricAttestation {
        ticket_id: ticket.approval_ticket_id.clone(),
        param_hash: ticket.param_hash,
        device_id: grant.device_id().into(),
        signature,
    })
}

pub fn validate_approval(
    grant: &DeviceGrant,
    ticket: &ApprovalTicket,
    submission: &ApprovalSubmission,
    now_ms: u64,
) -> Result<()> {
    if now_ms >= ticket.expires_at_ms {
        return Err(Error::Expired);
    }
    if !valid_id(&ticket.approval_ticket_id)
        || ticket.approval_ticket_id != submission.approval_ticket_id
        || ticket.param_hash != submission.param_hash
    {
        return Err(Error::Conflict);
    }
    match (ticket.risk_level, submission.decision) {
        (RiskLevel::High, ApprovalDecision::AllowOnce) => {
            let attestation = submission
                .biometric_attestation
                .as_ref()
                .ok_or(Error::Authentication)?;
            if attestation.ticket_id != ticket.approval_ticket_id
                || attestation.param_hash != ticket.param_hash
                || attestation.device_id != grant.device_id()
            {
                return Err(Error::Authentication);
            }
            let key = grant.biometric_key().ok_or(Error::Authentication)?;
            key.verify(&biometric_challenge(grant, ticket)?, &attestation.signature)
        }
        (level, ApprovalDecision::AllowWorkspace)
            if level == RiskLevel::High || !ticket.eligible_for_standing_grant =>
        {
            Err(Error::Authentication)
        }
        _ => Ok(()),
    }
}

impl HostSession {
    /// Supply the current authoritative ticket and apply the decision using the daemon's CAS.
    /// The CAS must atomically check the action identity, parameter hash and ticket revision.
    pub fn submit_approval(
        &self,
        ticket: &ApprovalTicket,
        submission: &ApprovalSubmission,
        now_ms: u64,
        cas: impl FnOnce(&ApprovalSubmission) -> Result<ApprovalReceipt>,
    ) -> Result<ApprovalReceipt> {
        self.with_authorization(|| {
            validate_approval(self.grant(), ticket, submission, now_ms)?;
            cas(submission)
        })
    }
}

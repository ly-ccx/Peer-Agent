use crate::{MobileError, Result, core};

#[derive(uniffi::Enum)]
pub enum MessageInput {
    Text { text: String },
    Voice { bytes: Vec<u8> },
}

impl From<MessageInput> for core::MessageInput {
    fn from(value: MessageInput) -> Self {
        match value {
            MessageInput::Text { text } => Self::Text(text),
            MessageInput::Voice { bytes } => Self::Voice(bytes),
        }
    }
}

#[derive(uniffi::Enum)]
pub enum MutationStatus {
    PendingSend,
    DispatchedUnknown { dispatch_id: String },
    Acknowledged { attempt_id: String },
    Withdrawn,
}

#[derive(uniffi::Record)]
pub struct QueuedMessage {
    pub host_id: String,
    pub client_mutation_id: String,
    pub target_id: String,
    pub input: MessageInput,
    pub status: MutationStatus,
}

pub(crate) fn queued_message(host_id: String, value: core::Mutation) -> QueuedMessage {
    QueuedMessage {
        host_id,
        client_mutation_id: value.client_mutation_id.to_string(),
        target_id: value.target_id,
        input: match value.input {
            core::MessageInput::Text(text) => MessageInput::Text { text },
            core::MessageInput::Voice(bytes) => MessageInput::Voice { bytes },
        },
        status: match value.state {
            core::MutationState::PendingSend => MutationStatus::PendingSend,
            core::MutationState::DispatchedUnknown { dispatch_id } => {
                MutationStatus::DispatchedUnknown {
                    dispatch_id: dispatch_id.to_string(),
                }
            }
            core::MutationState::Acknowledged { attempt_id } => {
                MutationStatus::Acknowledged { attempt_id }
            }
            core::MutationState::Withdrawn => MutationStatus::Withdrawn,
        },
    }
}

#[derive(uniffi::Enum)]
pub enum RiskLevel {
    Low,
    Medium,
    High,
}

#[derive(uniffi::Enum)]
pub enum ApprovalDecision {
    AllowOnce,
    AllowWorkspace,
    Deny,
}

#[derive(uniffi::Record)]
pub struct BiometricAttestation {
    pub ticket_id: String,
    pub param_hash: Vec<u8>,
    pub device_id: String,
    pub signature: Vec<u8>,
}

impl From<core::BiometricAttestation> for BiometricAttestation {
    fn from(value: core::BiometricAttestation) -> Self {
        Self {
            ticket_id: value.ticket_id,
            param_hash: value.param_hash.to_vec(),
            device_id: value.device_id,
            signature: value.signature,
        }
    }
}

#[derive(uniffi::Record)]
pub struct ApprovalSubmission {
    pub approval_ticket_id: String,
    pub param_hash: Vec<u8>,
    pub decision: ApprovalDecision,
    pub biometric_attestation: Option<BiometricAttestation>,
}

impl TryFrom<ApprovalSubmission> for core::ApprovalSubmission {
    type Error = MobileError;

    fn try_from(value: ApprovalSubmission) -> Result<Self> {
        let biometric_attestation = value
            .biometric_attestation
            .map(|a| -> Result<_> {
                Ok(core::BiometricAttestation {
                    ticket_id: a.ticket_id,
                    device_id: a.device_id,
                    signature: a.signature,
                    param_hash: a.param_hash.try_into().map_err(|_| MobileError::Invalid)?,
                })
            })
            .transpose()?;
        Ok(Self {
            approval_ticket_id: value.approval_ticket_id,
            param_hash: value
                .param_hash
                .try_into()
                .map_err(|_| MobileError::Invalid)?,
            decision: match value.decision {
                ApprovalDecision::AllowOnce => core::ApprovalDecision::AllowOnce,
                ApprovalDecision::AllowWorkspace => core::ApprovalDecision::AllowWorkspace,
                ApprovalDecision::Deny => core::ApprovalDecision::Deny,
            },
            biometric_attestation,
        })
    }
}

#[derive(uniffi::Enum)]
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

impl From<core::ApprovalReceipt> for ApprovalReceipt {
    fn from(value: core::ApprovalReceipt) -> Self {
        match value {
            core::ApprovalReceipt::Resolved {
                resolved_by,
                resolved_at_ms,
            } => Self::Resolved {
                resolved_by,
                resolved_at_ms,
            },
            core::ApprovalReceipt::AlreadyResolved {
                resolved_by,
                resolved_at_ms,
            } => Self::AlreadyResolved {
                resolved_by,
                resolved_at_ms,
            },
        }
    }
}

#[derive(uniffi::Enum)]
pub enum StopReceipt {
    Requested { request_id: String },
    Stopped { request_id: String },
    Unknown { request_id: String },
}

impl From<core::StopReceipt> for StopReceipt {
    fn from(value: core::StopReceipt) -> Self {
        match value {
            core::StopReceipt::Requested { request_id } => Self::Requested {
                request_id: request_id.to_string(),
            },
            core::StopReceipt::Stopped { request_id } => Self::Stopped {
                request_id: request_id.to_string(),
            },
            core::StopReceipt::Unknown { request_id } => Self::Unknown {
                request_id: request_id.to_string(),
            },
        }
    }
}

#[derive(uniffi::Record)]
pub struct LocalizedText {
    pub zh: String,
    pub en: String,
}

impl From<core::LocalizedText> for LocalizedText {
    fn from(value: core::LocalizedText) -> Self {
        Self {
            zh: value.zh,
            en: value.en,
        }
    }
}

#[derive(uniffi::Record)]
pub struct AvailableAction {
    pub action_id: String,
    pub kind: String,
    pub label: LocalizedText,
    pub enabled: bool,
    pub blocked_reason: Option<LocalizedText>,
    pub priority: u32,
}

impl From<core::AvailableAction> for AvailableAction {
    fn from(value: core::AvailableAction) -> Self {
        Self {
            action_id: value.action_id,
            kind: value.kind.as_str().to_owned(),
            label: value.label.into(),
            enabled: value.enabled,
            blocked_reason: value.blocked_reason.map(Into::into),
            priority: value.priority,
        }
    }
}

#[derive(uniffi::Record)]
pub struct MatterPresentationV1 {
    pub phase: String,
    pub tone: String,
    pub badge_label: LocalizedText,
    pub detail_line: Option<LocalizedText>,
    pub attention_flags: Vec<String>,
    pub duration_ms: Option<u64>,
    pub actions: Vec<AvailableAction>,
}

impl From<core::MatterPresentationV1> for MatterPresentationV1 {
    fn from(value: core::MatterPresentationV1) -> Self {
        Self {
            phase: value.phase.as_str().to_owned(),
            tone: value.tone.as_str().to_owned(),
            badge_label: value.badge_label.into(),
            detail_line: value.detail_line.map(Into::into),
            attention_flags: value
                .attention_flags
                .into_iter()
                .map(|flag| flag.as_str().to_owned())
                .collect(),
            duration_ms: value.duration_ms,
            actions: value.actions.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(uniffi::Record)]
pub struct Projection {
    pub host_id: String,
    pub id: String,
    pub title: String,
    pub detail: String,
    #[uniffi(default = None)]
    pub presentation: Option<MatterPresentationV1>,
}

impl From<core::Hosted<core::Projection>> for Projection {
    fn from(row: core::Hosted<core::Projection>) -> Self {
        Self {
            host_id: row.host_id,
            id: row.value.id,
            title: row.value.title,
            detail: row.value.detail,
            presentation: row.value.presentation.map(Into::into),
        }
    }
}

#[derive(uniffi::Record)]
pub struct Message {
    pub host_id: String,
    pub bot_id: String,
    pub message_id: String,
    pub author: String,
    pub text: String,
}

#[derive(uniffi::Record)]
pub struct PendingApproval {
    pub host_id: String,
    pub approval_ticket_id: String,
    pub param_hash: Vec<u8>,
    pub risk_level: RiskLevel,
    pub eligible_for_standing_grant: bool,
    pub expires_at_ms: u64,
    pub summary: String,
}

#[derive(uniffi::Record)]
pub struct ResolvedApproval {
    pub host_id: String,
    pub approval_ticket_id: String,
    pub receipt: ApprovalReceipt,
}

#[derive(uniffi::Record)]
pub struct HostSync {
    pub host_id: String,
    pub last_seen_seq: u64,
    pub last_synced_at_ms: Option<u64>,
}

impl From<core::SyncCursor> for HostSync {
    fn from(value: core::SyncCursor) -> Self {
        Self {
            host_id: value.host_id,
            last_seen_seq: value.last_seen_seq,
            last_synced_at_ms: value.last_synced_at_ms,
        }
    }
}

#[derive(uniffi::Record)]
pub struct LedgerEntry {
    pub currency: String,
    pub amount: String,
    pub subscription_equivalent: bool,
}

#[derive(uniffi::Record)]
pub struct LedgerSnapshot {
    pub today: Vec<LedgerEntry>,
    pub trailing_30_days: Vec<LedgerEntry>,
}

impl TryFrom<core::LedgerSnapshot> for LedgerSnapshot {
    type Error = MobileError;

    fn try_from(value: core::LedgerSnapshot) -> Result<Self> {
        fn convert(entries: Vec<core::LedgerEntry>) -> Result<Vec<LedgerEntry>> {
            entries
                .into_iter()
                .map(|entry| {
                    let amount =
                        serde_json::to_value(entry.amount).map_err(|_| MobileError::Invalid)?;
                    Ok(LedgerEntry {
                        subscription_equivalent: entry.is_subscription_equivalent(),
                        currency: entry.currency,
                        amount: amount.as_str().ok_or(MobileError::Invalid)?.into(),
                    })
                })
                .collect()
        }
        Ok(Self {
            today: convert(value.today)?,
            trailing_30_days: convert(value.trailing_30_days)?,
        })
    }
}

#[derive(uniffi::Record)]
pub struct HostLedger {
    pub host_id: String,
    pub ledger: LedgerSnapshot,
}

#[derive(uniffi::Record)]
pub struct ColleaguesTabViewModel {
    pub colleagues: Vec<Projection>,
    pub matters: Vec<Projection>,
}

#[derive(uniffi::Record)]
pub struct ConversationTabViewModel {
    pub conversations: Vec<Projection>,
    pub messages: Vec<Message>,
    pub artifacts: Vec<Projection>,
    pub diffs: Vec<Projection>,
    pub outbox: Vec<QueuedMessage>,
}

#[derive(uniffi::Record)]
pub struct ApprovalsTabViewModel {
    pub pending: Vec<PendingApproval>,
    pub resolved: Vec<ResolvedApproval>,
}

#[derive(uniffi::Record)]
pub struct HostsEnginesTabViewModel {
    pub hosts: Vec<HostSync>,
    pub runtimes: Vec<Projection>,
    pub host_ledgers: Vec<HostLedger>,
    pub aggregate: LedgerSnapshot,
}

#[derive(uniffi::Record)]
pub struct MobileSnapshot {
    pub colleagues: ColleaguesTabViewModel,
    pub conversation: ConversationTabViewModel,
    pub approvals: ApprovalsTabViewModel,
    pub hosts_engines: HostsEnginesTabViewModel,
}

#[derive(uniffi::Record)]
pub struct SnapshotUpdate {
    pub revision: u64,
    pub snapshot: MobileSnapshot,
}

impl TryFrom<core::MobileSnapshot> for MobileSnapshot {
    type Error = MobileError;

    fn try_from(value: core::MobileSnapshot) -> Result<Self> {
        let core::MobileSnapshot {
            colleagues,
            conversation,
            approvals,
            hosts_engines,
        } = value;
        Ok(Self {
            colleagues: ColleaguesTabViewModel {
                colleagues: colleagues.colleagues.into_iter().map(Into::into).collect(),
                matters: colleagues.matters.into_iter().map(Into::into).collect(),
            },
            conversation: ConversationTabViewModel {
                conversations: conversation
                    .conversations
                    .into_iter()
                    .map(Into::into)
                    .collect(),
                artifacts: conversation.artifacts.into_iter().map(Into::into).collect(),
                diffs: conversation.diffs.into_iter().map(Into::into).collect(),
                messages: conversation
                    .messages
                    .into_iter()
                    .map(|row| Message {
                        host_id: row.host_id,
                        bot_id: row.value.bot_id,
                        message_id: row.value.message_id,
                        author: row.value.author,
                        text: row.value.text,
                    })
                    .collect(),
                outbox: conversation
                    .outbox
                    .into_iter()
                    .map(|row| queued_message(row.host_id, row.value))
                    .collect(),
            },
            approvals: ApprovalsTabViewModel {
                pending: approvals
                    .pending
                    .into_iter()
                    .map(|row| PendingApproval {
                        host_id: row.host_id,
                        approval_ticket_id: row.value.approval_ticket_id,
                        param_hash: row.value.param_hash.to_vec(),
                        risk_level: match row.value.risk_level {
                            core::RiskLevel::Low => RiskLevel::Low,
                            core::RiskLevel::Medium => RiskLevel::Medium,
                            core::RiskLevel::High => RiskLevel::High,
                        },
                        eligible_for_standing_grant: row.value.eligible_for_standing_grant,
                        expires_at_ms: row.value.expires_at_ms,
                        summary: row.value.summary,
                    })
                    .collect(),
                resolved: approvals
                    .resolved
                    .into_iter()
                    .map(|row| ResolvedApproval {
                        host_id: row.host_id,
                        approval_ticket_id: row.value.ticket_id,
                        receipt: row.value.receipt.into(),
                    })
                    .collect(),
            },
            hosts_engines: HostsEnginesTabViewModel {
                hosts: hosts_engines.hosts.into_iter().map(Into::into).collect(),
                runtimes: hosts_engines.runtimes.into_iter().map(Into::into).collect(),
                host_ledgers: hosts_engines
                    .host_ledgers
                    .into_iter()
                    .map(|row| {
                        Ok(HostLedger {
                            host_id: row.host_id,
                            ledger: row.value.try_into()?,
                        })
                    })
                    .collect::<Result<_>>()?,
                aggregate: hosts_engines.aggregate.try_into()?,
            },
        })
    }
}

#[derive(uniffi::Enum)]
pub enum PushSummary {
    HighRiskApproval {
        host_id: String,
        ticket_id: String,
    },
    Approval {
        host_id: String,
        ticket_id: String,
        summary: String,
    },
    Question {
        host_id: String,
        question_id: String,
        summary: String,
    },
    Matter {
        host_id: String,
        matter_id: String,
        summary: String,
    },
    Budget {
        host_id: String,
        summary: String,
    },
    HostFault {
        host_id: String,
        summary: String,
    },
}

impl From<core::PushSummary> for PushSummary {
    fn from(value: core::PushSummary) -> Self {
        match value {
            core::PushSummary::HighRiskApproval { host_id, ticket_id } => {
                Self::HighRiskApproval { host_id, ticket_id }
            }
            core::PushSummary::Approval {
                host_id,
                ticket_id,
                summary,
            } => Self::Approval {
                host_id,
                ticket_id,
                summary,
            },
            core::PushSummary::Question {
                host_id,
                question_id,
                summary,
            } => Self::Question {
                host_id,
                question_id,
                summary,
            },
            core::PushSummary::Matter {
                host_id,
                matter_id,
                summary,
            } => Self::Matter {
                host_id,
                matter_id,
                summary,
            },
            core::PushSummary::Budget { host_id, summary } => Self::Budget { host_id, summary },
            core::PushSummary::HostFault { host_id, summary } => {
                Self::HostFault { host_id, summary }
            }
        }
    }
}

use crate::{
    ApprovalDecision, ApprovalReceipt, HostSync, LedgerSnapshot, MobileCoreHandle, PendingApproval,
    id, now,
};
use core::{RemoteRequest, RemoteResponse};
use peer_client_core as core;
use std::collections::HashMap;

type Result<T> = std::result::Result<T, RemoteOperationError>;

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum RemoteOperationError {
    #[error("conversation runtime locked")]
    ConversationRuntimeLocked { instance_id: Option<String> },
    #[error("approval revision changed")]
    ApprovalStaleRevision,
    #[error("biometric attestation required")]
    BiometricAttestationRequired,
    #[error("biometric attestation already used")]
    BiometricAttestationReplayed,
    #[error("device revoked")]
    DeviceRevoked,
    #[error("host unreachable")]
    HostUnreachable,
    #[error("operation conflicts with current state")]
    Conflict,
    #[error("invalid input")]
    InvalidInput,
    #[error("object not found")]
    NotFound,
    #[error("request denied")]
    Denied,
    #[error("outcome unknown")]
    OutcomeUnknown,
    #[error("host rejected operation: {code}")]
    CoreRejected { code: String },
}

impl From<core::Error> for RemoteOperationError {
    fn from(error: core::Error) -> Self {
        use core::RemoteErrorCode as Code;
        match error {
            core::Error::Rejected(rejection) => match rejection.code {
                Code::ConversationRuntimeLocked => Self::ConversationRuntimeLocked {
                    instance_id: rejection.locked_instance_id,
                },
                Code::ApprovalStaleRevision => Self::ApprovalStaleRevision,
                Code::BiometricAttestationRequired => Self::BiometricAttestationRequired,
                Code::BiometricAttestationReplayed => Self::BiometricAttestationReplayed,
                Code::DeviceRevoked => Self::DeviceRevoked,
                Code::HostUnreachable => Self::HostUnreachable,
                Code::Conflict => Self::Conflict,
                Code::InvalidInput => Self::InvalidInput,
                Code::NotFound => Self::NotFound,
                Code::Denied => Self::Denied,
                Code::OutcomeUnknown => Self::OutcomeUnknown,
                Code::CoreRejected => Self::CoreRejected {
                    code: rejection.host_code.unwrap_or_default(),
                },
            },
            core::Error::Revoked => Self::DeviceRevoked,
            core::Error::Offline => Self::HostUnreachable,
            core::Error::Invalid => Self::InvalidInput,
            _ => Self::Conflict,
        }
    }
}

macro_rules! view {
    ($name:ident { $($field:ident: $type:ty),* $(,)? }) => {
        #[derive(uniffi::Record)]
        pub struct $name { $(pub $field: $type),* }

        impl From<core::$name> for $name {
            fn from(record: core::$name) -> Self {
                Self { $($field: record.$field),* }
            }
        }
    };
}

#[derive(uniffi::Enum)]
pub enum RuntimeKind {
    Peer,
    Codex,
    ClaudeCode,
    Acp,
}

impl From<core::RuntimeKind> for RuntimeKind {
    fn from(kind: core::RuntimeKind) -> Self {
        match kind {
            core::RuntimeKind::Peer => Self::Peer,
            core::RuntimeKind::Codex => Self::Codex,
            core::RuntimeKind::ClaudeCode => Self::ClaudeCode,
            core::RuntimeKind::Acp => Self::Acp,
        }
    }
}

impl From<RuntimeKind> for core::RuntimeKind {
    fn from(kind: RuntimeKind) -> Self {
        match kind {
            RuntimeKind::Peer => Self::Peer,
            RuntimeKind::Codex => Self::Codex,
            RuntimeKind::ClaudeCode => Self::ClaudeCode,
            RuntimeKind::Acp => Self::Acp,
        }
    }
}

#[derive(uniffi::Record)]
pub struct EngineSelection {
    pub kind: RuntimeKind,
    pub instance_id: String,
    pub model: Option<String>,
    pub effort: Option<String>,
}

impl From<EngineSelection> for core::EngineSelection {
    fn from(value: EngineSelection) -> Self {
        Self {
            kind: value.kind.into(),
            instance_id: value.instance_id,
            model: value.model,
            effort: value.effort,
        }
    }
}

#[derive(uniffi::Record)]
pub struct HandoffTarget {
    pub workspace_id: String,
    pub source_conversation_id: String,
    pub target_instance_id: String,
    pub target_model: Option<String>,
    pub target_effort: Option<String>,
}

impl From<HandoffTarget> for core::HandoffTarget {
    fn from(target: HandoffTarget) -> Self {
        Self {
            workspace_id: target.workspace_id,
            source_conversation_id: target.source_conversation_id,
            target_instance_id: target.target_instance_id,
            target_model: target.target_model,
            target_effort: target.target_effort,
        }
    }
}

#[derive(uniffi::Record)]
pub struct ConversationHandoffOrigin {
    pub source_conversation_id: String,
    pub source_title: String,
    pub source_instance_id: String,
    pub source_kind: Option<RuntimeKind>,
    pub pack_bytes: u64,
    pub created_at: String,
}

#[derive(uniffi::Record)]
pub struct LockedConversationRuntime {
    pub kind: RuntimeKind,
    pub instance_id: String,
    pub manifest_id: String,
    pub locked_at: String,
    pub handoff_origin: Option<ConversationHandoffOrigin>,
}

impl From<core::LockedConversationRuntime> for LockedConversationRuntime {
    fn from(value: core::LockedConversationRuntime) -> Self {
        Self {
            kind: value.kind.into(),
            instance_id: value.instance_id,
            manifest_id: value.manifest_id,
            locked_at: value.locked_at,
            handoff_origin: value
                .handoff_origin
                .map(|origin| ConversationHandoffOrigin {
                    source_conversation_id: origin.source_conversation_id,
                    source_title: origin.source_title,
                    source_instance_id: origin.source_instance_id,
                    source_kind: origin.source_kind.map(Into::into),
                    pack_bytes: origin.pack_bytes as u64,
                    created_at: origin.created_at,
                }),
        }
    }
}

#[derive(uniffi::Record)]
pub struct RemoteContextHandoffPack {
    pub pack_version: u32,
    pub source_runtime_instance_id: String,
    pub source_runtime_kind: Option<RuntimeKind>,
    pub source_attempt_id: Option<String>,
    pub matter_id: Option<String>,
    pub current_goal: String,
    pub decisions: Vec<String>,
    pub touched_files: Vec<String>,
    pub file_revisions: HashMap<String, String>,
    pub recent_turns_summary: String,
    pub open_questions: Vec<String>,
    pub source_links: Vec<String>,
}

impl From<core::ContextHandoffPack> for RemoteContextHandoffPack {
    fn from(pack: core::ContextHandoffPack) -> Self {
        Self {
            pack_version: pack.pack_version,
            source_runtime_instance_id: pack.source_runtime_instance_id,
            source_runtime_kind: pack.source_runtime_kind.map(Into::into),
            source_attempt_id: pack.source_attempt_id,
            matter_id: pack.matter_id,
            current_goal: pack.current_goal,
            decisions: pack.decisions,
            touched_files: pack.touched_files,
            file_revisions: pack.file_revisions.into_iter().collect(),
            recent_turns_summary: pack.recent_turns_summary,
            open_questions: pack.open_questions,
            source_links: pack.source_links,
        }
    }
}

view!(HandoffAdmission {
    admitted: bool, revision: Option<u64>, code: Option<String>, diagnostic: Option<String>,
});

#[derive(uniffi::Record)]
pub struct HandoffPreviewReceipt {
    pub version: u32,
    pub source_revision: String,
    pub settled: bool,
    pub blockers: Vec<String>,
    pub byte_length: Option<u64>,
    pub truncated: bool,
    pub pack: Option<RemoteContextHandoffPack>,
    pub target_admission: HandoffAdmission,
}

impl From<core::HandoffPreviewReceipt> for HandoffPreviewReceipt {
    fn from(receipt: core::HandoffPreviewReceipt) -> Self {
        Self {
            version: receipt.version,
            source_revision: receipt.source_revision,
            settled: receipt.settled,
            blockers: receipt.blockers,
            byte_length: receipt.byte_length,
            truncated: receipt.truncated,
            pack: receipt.pack.map(Into::into),
            target_admission: receipt.target_admission.into(),
        }
    }
}

#[derive(uniffi::Record)]
pub struct HandoffCommitReceipt {
    pub version: u32,
    pub conversation_id: String,
    pub locked_runtime: LockedConversationRuntime,
}

impl From<core::HandoffCommitReceipt> for HandoffCommitReceipt {
    fn from(receipt: core::HandoffCommitReceipt) -> Self {
        Self {
            version: receipt.version,
            conversation_id: receipt.conversation_id,
            locked_runtime: receipt.locked_runtime.into(),
        }
    }
}
view!(ReleaseRuntimeReceipt {
    released_count: u64,
    skipped_busy_count: u64
});
view!(RevocationReceipt {
    device_id: String,
    revoked: bool,
    relay_cleanup_pending: bool
});
view!(PushEnvelope { event_seq: u64, encrypted_envelope: Vec<u8> });

#[derive(uniffi::Enum)]
pub enum DeviceChannel {
    Lan,
    Direct,
    Relay,
}

#[derive(uniffi::Record)]
pub struct PairedDevice {
    pub device_id: String,
    pub device_name: String,
    pub paired_at_ms: u64,
    pub last_active_at_ms: u64,
    pub channel: Option<DeviceChannel>,
    pub active_connections: u64,
}

impl From<core::PairedDevice> for PairedDevice {
    fn from(device: core::PairedDevice) -> Self {
        Self {
            device_id: device.device_id,
            device_name: device.device_name,
            paired_at_ms: device.paired_at_ms,
            last_active_at_ms: device.last_active_at_ms,
            active_connections: device.active_connections,
            channel: device.channel.map(|channel| match channel {
                core::DeviceChannel::Lan => DeviceChannel::Lan,
                core::DeviceChannel::Direct => DeviceChannel::Direct,
                core::DeviceChannel::Relay => DeviceChannel::Relay,
            }),
        }
    }
}

#[derive(uniffi::Enum)]
pub enum PushPlatform {
    Apns,
    Fcm,
    Direct,
}

view!(BotProjection {
    workspace_id: String, name: String, status: String, conversation_id: Option<String>,
});
view!(MatterLink {
    title: String,
    url: String
});

#[derive(uniffi::Record)]
pub struct ConversationProjection {
    pub workspace_id: String,
    pub conversation_id: String,
    pub title: String,
    pub runtime_state: String,
    pub locked_runtime: Option<LockedConversationRuntime>,
    pub handoff_destination_id: Option<String>,
    pub active_turn_id: Option<String>,
    pub active_run_id: Option<String>,
}

impl From<core::ConversationProjection> for ConversationProjection {
    fn from(row: core::ConversationProjection) -> Self {
        Self {
            workspace_id: row.workspace_id,
            conversation_id: row.conversation_id,
            title: row.title,
            runtime_state: row.runtime_state,
            locked_runtime: row.locked_runtime.map(Into::into),
            handoff_destination_id: row.handoff_destination_id,
            active_turn_id: row.active_turn_id,
            active_run_id: row.active_run_id,
        }
    }
}

#[derive(uniffi::Record)]
pub struct MatterProjection {
    pub workspace_id: String,
    pub matter_id: String,
    pub title: String,
    pub status: String,
    pub revision: u64,
    pub waiting_reason: Option<String>,
    pub blockers: Vec<String>,
    pub external_links: Vec<MatterLink>,
    pub active_session_id: Option<String>,
    pub active_attempt_id: Option<String>,
    pub lifecycle_state: Option<String>,
    pub waiting_on: Option<String>,
    pub latest_report_path: Option<String>,
    pub diff_summary: Option<String>,
    #[uniffi(default = None)]
    pub presentation: Option<crate::view::MatterPresentationV1>,
}

impl From<core::MatterProjection> for MatterProjection {
    fn from(row: core::MatterProjection) -> Self {
        Self {
            workspace_id: row.workspace_id,
            matter_id: row.matter_id,
            title: row.title,
            status: row.status,
            revision: row.revision,
            waiting_reason: row.waiting_reason,
            blockers: row.blockers,
            external_links: row.external_links.into_iter().map(Into::into).collect(),
            active_session_id: row.active_session_id,
            active_attempt_id: row.active_attempt_id,
            lifecycle_state: row.lifecycle_state,
            waiting_on: row.waiting_on,
            latest_report_path: row.latest_report_path,
            diff_summary: row.diff_summary,
            presentation: row.presentation.map(Into::into),
        }
    }
}

#[derive(uniffi::Record)]
pub struct ApprovalProjection {
    pub workspace_id: String,
    pub approval_revision: String,
    pub ticket: PendingApproval,
}

#[derive(uniffi::Record)]
pub struct RuntimeHealth {
    pub instance_id: String,
    pub manifest_id: String,
    pub kind: Option<RuntimeKind>,
    pub enabled: bool,
    pub busy_processes: u64,
    pub idle_processes: u64,
}

impl From<core::RuntimeHealth> for RuntimeHealth {
    fn from(row: core::RuntimeHealth) -> Self {
        Self {
            instance_id: row.instance_id,
            manifest_id: row.manifest_id,
            kind: row.kind.map(Into::into),
            enabled: row.enabled,
            busy_processes: row.busy_processes,
            idle_processes: row.idle_processes,
        }
    }
}

#[derive(uniffi::Enum)]
pub enum StructuredProjection {
    Bot {
        item: BotProjection,
    },
    Conversation {
        item: ConversationProjection,
    },
    Message {
        conversation_id: String,
        created_at_ms: u64,
        item: crate::Message,
    },
    Matter {
        item: MatterProjection,
    },
    Approval {
        item: ApprovalProjection,
    },
    Usage {
        item: LedgerSnapshot,
    },
    Runtime {
        item: RuntimeHealth,
    },
}

#[derive(uniffi::Record)]
pub struct HostedProjection {
    pub host_id: String,
    pub projection: StructuredProjection,
}

impl TryFrom<core::Hosted<core::D3Entity>> for HostedProjection {
    type Error = RemoteOperationError;

    fn try_from(row: core::Hosted<core::D3Entity>) -> Result<Self> {
        let projection = match row.value {
            core::D3Entity::Bot(item) => StructuredProjection::Bot { item: item.into() },
            core::D3Entity::Conversation(item) => {
                StructuredProjection::Conversation { item: item.into() }
            }
            core::D3Entity::Message(row_message) => StructuredProjection::Message {
                conversation_id: row_message.conversation_id,
                created_at_ms: row_message.created_at_ms,
                item: crate::Message {
                    host_id: row.host_id.clone(),
                    bot_id: row_message.message.bot_id,
                    message_id: row_message.message.message_id,
                    author: row_message.message.author,
                    text: row_message.message.text,
                },
            },
            core::D3Entity::Matter(item) => StructuredProjection::Matter { item: item.into() },
            core::D3Entity::Approval(item) => StructuredProjection::Approval {
                item: ApprovalProjection {
                    workspace_id: item.workspace_id,
                    approval_revision: item.approval_revision,
                    ticket: PendingApproval {
                        host_id: row.host_id.clone(),
                        approval_ticket_id: item.ticket.approval_ticket_id,
                        param_hash: item.ticket.param_hash.to_vec(),
                        risk_level: match item.ticket.risk_level {
                            core::RiskLevel::Low => crate::RiskLevel::Low,
                            core::RiskLevel::Medium => crate::RiskLevel::Medium,
                            core::RiskLevel::High => crate::RiskLevel::High,
                        },
                        eligible_for_standing_grant: item.ticket.eligible_for_standing_grant,
                        expires_at_ms: item.ticket.expires_at_ms,
                        summary: item.ticket.summary,
                    },
                },
            },
            core::D3Entity::Ledger(item) => StructuredProjection::Usage {
                item: item
                    .try_into()
                    .map_err(|_| RemoteOperationError::Conflict)?,
            },
            core::D3Entity::Runtime(item) => StructuredProjection::Runtime { item: item.into() },
        };
        Ok(Self {
            host_id: row.host_id,
            projection,
        })
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl MobileCoreHandle {
    pub fn structured_snapshot(&self, host_id: Option<String>) -> Result<Vec<HostedProjection>> {
        self.mirror
            .structured_projection(host_id.as_deref())?
            .into_iter()
            .map(TryInto::try_into)
            .collect()
    }

    pub async fn sync_structured(&self, host_id: String) -> Result<HostSync> {
        let now = now().map_err(|_| RemoteOperationError::InvalidInput)?;
        Ok(self.pool.sync(&host_id, now).await?.into())
    }

    pub async fn send_message(
        &self,
        host_id: String,
        workspace_id: String,
        conversation_id: Option<String>,
        client_mutation_id: String,
        text: String,
        engine: Option<EngineSelection>,
    ) -> Result<String> {
        let request = core::SendMessage {
            client_mutation_id: id(&client_mutation_id)
                .map_err(|_| RemoteOperationError::InvalidInput)?,
            workspace_id,
            conversation_id,
            text,
            engine: engine.map(Into::into),
        };
        match self
            .pool
            .request_d3(&host_id, RemoteRequest::SendMessage(request))
            .await?
        {
            RemoteResponse::Dispatch(core::DispatchReceipt::Acknowledged { attempt_id }) => {
                Ok(attempt_id)
            }
            _ => Err(RemoteOperationError::OutcomeUnknown),
        }
    }

    pub async fn resolve_approval(
        &self,
        host_id: String,
        ticket_id: String,
        approval_revision: String,
        param_hash: Vec<u8>,
        decision: ApprovalDecision,
        authenticate_biometric: bool,
    ) -> Result<ApprovalReceipt> {
        let mut request = core::ResolveApproval {
            approval_ticket_id: ticket_id,
            approval_revision,
            param_hash: param_hash
                .try_into()
                .map_err(|_| RemoteOperationError::InvalidInput)?,
            decision: match decision {
                ApprovalDecision::AllowOnce => core::ApprovalDecision::AllowOnce,
                ApprovalDecision::AllowWorkspace => core::ApprovalDecision::AllowWorkspace,
                ApprovalDecision::Deny => core::ApprovalDecision::Deny,
            },
            biometric_attestation: None,
        };
        if authenticate_biometric {
            request.biometric_attestation = Some(
                self.pool
                    .attest_d3(&host_id, &request, &self.hardware)
                    .await
                    .map_err(|error| match error {
                        core::Error::Authentication => {
                            RemoteOperationError::BiometricAttestationRequired
                        }
                        error => error.into(),
                    })?,
            );
        }
        match self
            .pool
            .request_d3(&host_id, RemoteRequest::ResolveApproval(request))
            .await?
        {
            RemoteResponse::Approval(receipt) => Ok(receipt.into()),
            _ => Err(RemoteOperationError::OutcomeUnknown),
        }
    }

    pub async fn stop_remote_run(
        &self,
        host_id: String,
        request_id: String,
        run_id: String,
        attempt_id: String,
    ) -> Result<crate::StopReceipt> {
        let request_id = id(&request_id).map_err(|_| RemoteOperationError::InvalidInput)?;
        Ok(self
            .pool
            .request_remote_stop(
                &host_id,
                core::StopTarget {
                    request_id,
                    run_id,
                    attempt_id,
                },
            )
            .await?
            .into())
    }

    pub async fn handoff_preview(
        &self,
        host_id: String,
        target: HandoffTarget,
    ) -> Result<HandoffPreviewReceipt> {
        match self
            .pool
            .request_d3(
                &host_id,
                RemoteRequest::ConversationHandoffPreview(target.into()),
            )
            .await?
        {
            RemoteResponse::HandoffPreview(receipt) => Ok(receipt.into()),
            _ => Err(RemoteOperationError::Conflict),
        }
    }

    pub async fn handoff_commit(
        &self,
        host_id: String,
        target: HandoffTarget,
        source_revision: String,
        target_revision: u64,
        operation_id: String,
    ) -> Result<HandoffCommitReceipt> {
        let request = core::HandoffCommit {
            target: target.into(),
            source_revision,
            target_revision,
            operation_id,
        };
        match self
            .pool
            .request_d3(&host_id, RemoteRequest::ConversationHandoffCommit(request))
            .await?
        {
            RemoteResponse::HandoffCommit(receipt) => Ok(receipt.into()),
            _ => Err(RemoteOperationError::OutcomeUnknown),
        }
    }

    pub async fn release_runtime_pool(
        &self,
        host_id: String,
        instance_id: Option<String>,
    ) -> Result<ReleaseRuntimeReceipt> {
        match self
            .pool
            .request_d3(&host_id, RemoteRequest::ReleaseRuntimePool { instance_id })
            .await?
        {
            RemoteResponse::RuntimeReleased(receipt) => Ok(receipt.into()),
            _ => Err(RemoteOperationError::OutcomeUnknown),
        }
    }

    pub async fn list_paired_devices(&self, host_id: String) -> Result<Vec<PairedDevice>> {
        match self
            .pool
            .request_d3(&host_id, RemoteRequest::ListPairedDevices)
            .await?
        {
            RemoteResponse::PairedDevices(devices) => {
                Ok(devices.into_iter().map(Into::into).collect())
            }
            _ => Err(RemoteOperationError::Conflict),
        }
    }

    pub async fn revoke_paired_device(
        &self,
        host_id: String,
        device_id: String,
    ) -> Result<RevocationReceipt> {
        match self
            .pool
            .request_d3(&host_id, RemoteRequest::RevokePairedDevice { device_id })
            .await?
        {
            RemoteResponse::DeviceRevocation(receipt) => Ok(receipt.into()),
            _ => Err(RemoteOperationError::OutcomeUnknown),
        }
    }

    pub async fn register_push_subscription(
        &self,
        host_id: String,
        platform: PushPlatform,
        device_push_token: String,
    ) -> Result<bool> {
        let platform = match platform {
            PushPlatform::Apns => core::PushPlatform::Apns,
            PushPlatform::Fcm => core::PushPlatform::Fcm,
            PushPlatform::Direct => core::PushPlatform::Direct,
        };
        let request = RemoteRequest::RegisterPushSubscription(core::PushSubscription {
            platform,
            device_push_token,
        });
        match self.pool.request_d3(&host_id, request).await? {
            RemoteResponse::PushSubscriptionChanged { changed } => Ok(changed),
            _ => Err(RemoteOperationError::OutcomeUnknown),
        }
    }

    pub async fn unregister_push_subscription(&self, host_id: String) -> Result<bool> {
        match self
            .pool
            .request_d3(&host_id, RemoteRequest::UnregisterPushSubscription)
            .await?
        {
            RemoteResponse::PushSubscriptionChanged { changed } => Ok(changed),
            _ => Err(RemoteOperationError::OutcomeUnknown),
        }
    }

    pub async fn pull_push_envelopes(
        &self,
        host_id: String,
        since_event_seq: u64,
    ) -> Result<Vec<PushEnvelope>> {
        match self
            .pool
            .request_d3(
                &host_id,
                RemoteRequest::PullPushEnvelopes { since_event_seq },
            )
            .await?
        {
            RemoteResponse::PushEnvelopes(envelopes) => {
                Ok(envelopes.into_iter().map(Into::into).collect())
            }
            _ => Err(RemoteOperationError::Conflict),
        }
    }
}

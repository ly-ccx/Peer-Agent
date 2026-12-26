//! Additive bindings. The original D3 records retain their wire layout.
use crate::{MobileCoreHandle, RemoteOperationError};
use peer_client_core as core;
type Result<T> = std::result::Result<T, RemoteOperationError>;

#[derive(uniffi::Record)]
pub struct MatterProjectionV2 {
    pub matter_id: String,
    pub number: u64,
    pub version: u64,
    pub brief_revision: u64,
    pub run_id: Option<String>,
    pub result_id: Option<String>,
    pub epoch: Option<u64>,
    pub semantic_code: String,
    pub display_zh: String,
    pub display_en: String,
    pub action_ids: Vec<String>,
    #[uniffi(default = None)]
    pub presentation: Option<crate::view::MatterPresentationV1>,
}
#[derive(uniffi::Record)]
pub struct TurnAttemptProjectionV2 {
    pub attempt_id: String,
    pub input_id: String,
    pub version: u64,
    pub retryable: bool,
    pub message_id: Option<String>,
    pub action_ids: Vec<String>,
}
#[derive(uniffi::Record)]
pub struct NeedsYouActionProjectionV2 {
    pub action_id: String,
    pub version: u64,
    pub kind: String,
    pub enabled: bool,
    pub display_zh: String,
    pub display_en: String,
    pub blocked_reason: Option<String>,
    pub target: String,
}
#[derive(uniffi::Record)]
pub struct LogicalSnapshotV2 {
    pub host_id: String,
    pub workspace_id: String,
    pub logical_conversation_id: String,
    pub generation: u64,
    pub snapshot_seq: u64,
    pub items: Vec<MatterProjectionV2>,
    pub attempts: Vec<TurnAttemptProjectionV2>,
    pub actions: Vec<NeedsYouActionProjectionV2>,
    /// Complete versioned projection, including nested verification, failure and rail facts.
    pub projection_json: String,
}
impl LogicalSnapshotV2 {
    fn from_snapshot(host_id: String, s: core::LogicalSnapshotV2) -> Result<Self> {
        let p = s.projection;
        let projection_json =
            serde_json::to_string(&p).map_err(|_| RemoteOperationError::InvalidInput)?;
        Ok(Self {
            host_id,
            workspace_id: s.workspace_id,
            logical_conversation_id: p.logical_conversation_id,
            generation: p.generation,
            snapshot_seq: p.snapshot_seq,
            projection_json,
            items: p
                .items
                .into_iter()
                .map(|m| MatterProjectionV2 {
                    matter_id: m.matter_id,
                    number: m.number,
                    version: m.version,
                    brief_revision: m.brief_revision,
                    run_id: m.run_id,
                    result_id: m.result_id,
                    epoch: m.epoch,
                    semantic_code: m.semantic_code,
                    display_zh: m.display.zh,
                    display_en: m.display.en,
                    action_ids: m.action_ids,
                    presentation: Some(m.presentation.into()),
                })
                .collect(),
            attempts: p
                .attempts
                .into_iter()
                .map(|a| TurnAttemptProjectionV2 {
                    attempt_id: a.attempt_id,
                    input_id: a.input_id,
                    version: a.version,
                    retryable: a.retryable,
                    message_id: a.message_id,
                    action_ids: a.action_ids,
                })
                .collect(),
            actions: p
                .actions
                .into_iter()
                .map(|a| NeedsYouActionProjectionV2 {
                    action_id: a.action_id,
                    version: a.version,
                    kind: a.kind,
                    enabled: a.enabled,
                    display_zh: a.display.zh,
                    display_en: a.display.en,
                    blocked_reason: a.blocked_reason,
                    target: a.target,
                })
                .collect(),
        })
    }
}

#[derive(uniffi::Enum)]
pub enum LegacySourceV2 {
    Message {
        conversation_id: String,
        message_id: String,
    },
    Matter {
        matter_id: String,
    },
}
impl From<LegacySourceV2> for core::LegacySource {
    fn from(v: LegacySourceV2) -> Self {
        match v {
            LegacySourceV2::Message {
                conversation_id,
                message_id,
            } => Self::Message {
                conversation_id,
                message_id,
            },
            LegacySourceV2::Matter { matter_id } => Self::Matter { matter_id },
        }
    }
}
#[derive(uniffi::Record)]
pub struct LegacyDeepLinkResolutionV2 {
    pub host_id: String,
    pub workspace_id: String,
    pub logical_conversation_id: String,
    pub archive_only: bool,
    pub seq: Option<u64>,
    pub anchor: String,
}
#[derive(uniffi::Record)]
pub struct OfflineMutationV2 {
    pub operation_id: String,
    pub action_id: String,
    pub expected_version: u64,
    pub answers_json: Option<String>,
}
#[derive(uniffi::Record)]
pub struct OfflineMutationReceiptV2 {
    pub operation_id: String,
    pub newly_queued: bool,
}
#[uniffi::export(async_runtime = "tokio")]
impl MobileCoreHandle {
    pub async fn sync_logical_v2(
        &self,
        host_id: String,
        workspace_id: String,
        sources: Vec<LegacySourceV2>,
    ) -> Result<LogicalSnapshotV2> {
        let s = self
            .pool
            .sync_logical(
                &host_id,
                &workspace_id,
                sources.into_iter().map(Into::into).collect(),
            )
            .await?;
        LogicalSnapshotV2::from_snapshot(host_id, s)
    }
    pub fn logical_snapshot_v2(
        &self,
        host_id: String,
        workspace_id: String,
        logical_conversation_id: String,
    ) -> Result<Option<LogicalSnapshotV2>> {
        self.mirror
            .logical_snapshot(&host_id, &workspace_id, &logical_conversation_id)?
            .map(|s| LogicalSnapshotV2::from_snapshot(host_id, s))
            .transpose()
    }
    pub fn resolve_legacy_v2(
        &self,
        host_id: String,
        source: LegacySourceV2,
    ) -> Result<Option<LegacyDeepLinkResolutionV2>> {
        let Some(r) = self.mirror.resolve_link(&host_id, &source.into())? else {
            return Ok(None);
        };
        let (archive_only, seq, anchor) = match r.target {
            core::LegacyAnchor::Timeline { seq, anchor } => (false, Some(seq), anchor),
            core::LegacyAnchor::Archive { matter_id } => (true, None, matter_id),
            core::LegacyAnchor::Matter { matter_id } => (false, None, matter_id),
        };
        Ok(Some(LegacyDeepLinkResolutionV2 {
            host_id,
            workspace_id: r.workspace_id,
            logical_conversation_id: r.logical_conversation_id,
            archive_only,
            seq,
            anchor,
        }))
    }
    pub fn enqueue_logical_v2(
        &self,
        host_id: String,
        workspace_id: String,
        logical_conversation_id: String,
        mutation: OfflineMutationV2,
    ) -> Result<OfflineMutationReceiptV2> {
        let m = core::OfflineMutationV2 {
            operation_id: mutation.operation_id,
            action_id: mutation.action_id,
            expected_version: mutation.expected_version,
            answers: mutation
                .answers_json
                .map(|v| core::OfflineMutationV2::decode_answers(v.as_bytes()))
                .transpose()
                .map_err(|_| RemoteOperationError::InvalidInput)?,
        };
        let newly_queued =
            self.mirror
                .enqueue_logical(&host_id, &workspace_id, &logical_conversation_id, &m)?;
        Ok(OfflineMutationReceiptV2 {
            operation_id: m.operation_id,
            newly_queued,
        })
    }
}

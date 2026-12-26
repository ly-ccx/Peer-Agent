//! Strongly typed Wave 0–2 domain RPC facade directly over
//! [`peer_core_rpc::LocalCoreClient`] (zero hand-written JSON-RPC transport).

#![forbid(unsafe_code)]

pub mod automations;
pub mod capabilities;
pub mod conversation;
mod decode;
pub(crate) mod editor;
pub mod group;
pub mod matter;
pub mod runtime;
pub mod settings;
pub mod types;
pub mod usage;
pub mod workbench;
pub(crate) mod worker_conversation;
pub mod worker_delivery;

#[cfg(test)]
pub(crate) const READ_INPUT_IMAGE: &str = peer_contract::registry::PROJECT_BOT_READ_INPUT_IMAGE;
#[cfg(test)]
pub(crate) const CONVERSATION_CHANGED: &str =
    peer_contract::registry::PROJECT_BOT_CONVERSATION_CHANGED;
pub(crate) const BOT_CHANGED: &str = peer_contract::registry::PROJECT_BOT_CHANGED;

pub use automations::{
    AutomationCenterState, AutomationProposalItem, AutomationRoutineItem, AutomationRunRecord,
    decode_routines_list,
};
pub use capabilities::{
    CapabilityWorkbenchState, CapabilityWorkbenchTab, InstalledSkillItem, MarketplaceSkillItem,
    McpProjectedTool, McpServerRecord, decode_installed_skills, decode_mcp_servers,
};
pub use settings::{
    AppearanceDiffStyle, BotMemoryCandidate, BotMemoryEntry, BotMemoryState, FullSettingsState,
    GlobalSearchCategory, GlobalSearchHit, LlmChannelModelEntry, LlmProviderRecord,
    ModelRoutingRoleEntry, ModelRoutingState, OAuthSessionPhase, OAuthSessionState,
    RemoteAccessState, RemotePairedDevice, RemotePairingSession, RuntimeDirectoryEntry,
    RuntimeDirectoryState, SecurityCenterState, SettingsSection, ShortcutBinding,
    UpdateCenterState, UpdateChannelPreference, VaultApprovalRuleItem, VaultTemplateRecord,
    apply_channel_budget_response, apply_settings_json, auth_method_display_label,
    build_redacted_diagnostics_json, decode_model_routing, decode_providers_list,
    decode_remote_access_state, decode_runtime_directory, decode_sandbox_status,
    decode_security_center_extras, default_shortcut_bindings, oauth_flow_display_label,
    oauth_status_display_label, protocol_display_label, resolve_settings_section,
};
pub use usage::{
    DailyActivityPoint, NativeCosts, QuotaChannelCard, QuotaHealth, QuotaWindowItem,
    UnifiedUsageState, UsageAttributionRow, UsageHeatmapCell, format_compact_tokens,
    merge_usage_snapshot, sort_quota_channels,
};

pub use conversation::{
    AnswerDecisionRequest, ApprovalDecisionState, AttachmentKind, BotActivityNotification,
    ComposerAttachmentPayload, ConversationCard, ConversationMessage, ConversationRole,
    DecideApprovalRequest, DecideObligationRequest, DecisionGateCardModel, DecisionGateOption,
    DecisionGateStatus, DeliveryReceiptState, FailureCardModel, HandoffCardModel,
    LiveTurnStreamState, MatterAnchorModel, NeedsYouBanner, QuietStepItem, QuietStepStatus,
    QuoteReference, ReadConversationRequest, ReadConversationResponse, ReadInlineCanvasRequest,
    ReadInlineCanvasResponse, SubmitInputRequest, SubmitInputResponse, ToolApprovalCardModel,
    decode_read_conversation, prune_dangling_reply_refs,
};
pub use group::{
    ArchiveGroupChatRequest, CancelGroupTurnRequest, CreateGroupChatRequest, GROUP_MAX_MEMBERS,
    GROUP_MIN_MEMBERS, GroupChatEventItem, GroupChatPatch, GroupEventAuthorKind, GroupEventKind,
    GroupMentionSpan, GroupMutationResponse, GroupWindowResponse, SendGroupChatRequest,
    UpdateGroupChatRequest, decode_group_window, validate_group_editor_input,
};
pub use matter::{
    MatterArtifactMeta, MatterClosePreviewResponse, MatterCloseRequest, MatterClosingBlocker,
    MatterCollaborationEvent, MatterDeliveryCandidate, MatterDetailSnapshot, MatterDiffSummary,
    MatterForceCloseRequest, MatterGetRequest, MatterHandoffRuntimeRequest,
    MatterReadArtifactRequest, MatterRequestRevisionRequest, MatterRunItem, MatterWaitKind,
    MatterWaitLinkItem, MatterWaitState, MatterWorktreeFacts, MatterWorktreeHandoffRequest,
    decode_close_preview, decode_matter_detail, decode_matter_events,
};
pub use runtime::{
    GitOverviewState, GitRepoSummary, InputPredictionCandidate, InputPredictionRequest,
    ManagedWorktreeItem, RuntimeCatalogState, RuntimeEngineOption, RuntimeModelOption,
    SetConversationRuntimeRequest, WorkspaceAccessLevel, decode_git_overview,
    decode_input_prediction, decode_runtime_catalog, decode_runtime_catalog_with_llm,
    looks_like_uuid, normalize_and_dedup_efforts, short_branch_name,
};
pub use types::{
    BootstrapSnapshot, BotAvatarModel, BotKind, BotListItem, BotListResponse, BotListSession,
    BotMutationResponse, BotProfileSummary, BotStateSummary, CorePingResult, GlobalBotPreferences,
    GroupChatListResponse, GroupChatMeta, GroupChatView, HostProbeResult, LocalizedText,
    MatterPresentationPhase, MatterPresentationTone, MatterPresentationV1, MatterProjectionItem,
    ProjectionSnapshot, ReadAvatarResponse, ReadProjectionRequest, RuntimeBinding,
    SettingsAppearance, SettingsAppearanceMode, SettingsSnapshot, WorkspaceSummary,
};
pub use workbench::{
    ControlledPreviewState, DiffLineKind, DiffLineRow, DiffSplitRow, ExpandedCanvasArtifact,
    ExternalPreviewRequest, FsDirEntry, GitChangedFile, GitChangesSnapshot, OpenUiFieldRow,
    OpenUiResultState, ParsedDiffDocument, ReadDirResponse, ReadFileResponse,
    ResourceEditDraftState, SelectionFeedbackItem, WorkbenchDocumentState, WorkbenchPageDetail,
    WorkbenchPageFormat, WorkbenchPageRevision, WorkbenchPageSummary, WorkbenchPlanItem,
    WorkbenchWorkspaceState, build_simple_unified_diff, build_split_rows, decode_file_read,
    decode_page_list, decode_read_dir, detect_language_from_path, parse_unified_diff,
    short_version_tag,
};

use peer_contract::matter::{DecisionAnswer, DetailPage, ForceClose, MatterQuery, Versioned};
use peer_core_rpc::{
    BundleRebindOutcome, ConnectionState, DefaultReverseHostHandler, FilteredEventReceiver,
    HostNotificationEvent, LocalCoreClient, LocalCoreClientConfig, LocalCoreError, RpcError,
    TransportMode,
};
use serde_json::{Value, json};
use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};
use tokio::io::{AsyncRead, AsyncWrite};

/// Reverse host surface identifier declared by the pure-Rust NSH desktop shell.
pub const NSH_HOST_SURFACE: &str = "peer-desktop-nsh";

#[cfg(test)]
type ReadTrace = Arc<std::sync::Mutex<Vec<(String, bool, usize, usize)>>>;

/// Strongly typed domain RPC client wrapping [`LocalCoreClient`].
#[derive(Clone, Debug)]
pub struct PeerRpcClient {
    #[cfg(test)]
    pub(crate) reads: ReadTrace,
    inner: LocalCoreClient,
    daemon_home: Option<PathBuf>,
}

impl PeerRpcClient {
    /// Connects directly to `peer-native` using [`LocalCoreClient::connect`].
    pub async fn connect(config: LocalCoreClientConfig) -> Result<Self, LocalCoreError> {
        let daemon_home =
            matches!(config.transport, TransportMode::Daemon).then(|| config.data_home.clone());
        let inner = LocalCoreClient::connect(config).await?;
        Ok(Self {
            inner,
            daemon_home,
            #[cfg(test)]
            reads: Default::default(),
        })
    }

    /// Connects over an arbitrary bidirectional byte stream (used by tests).
    pub async fn connect_io<R, W>(
        reader: R,
        writer: W,
        config: LocalCoreClientConfig,
    ) -> Result<Self, LocalCoreError>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let inner = LocalCoreClient::connect_io(reader, writer, config).await?;
        Ok(Self {
            inner,
            daemon_home: None,
            #[cfg(test)]
            reads: Default::default(),
        })
    }

    /// Wraps an already-connected [`LocalCoreClient`].
    pub fn from_client(inner: LocalCoreClient) -> Self {
        Self {
            inner,
            daemon_home: None,
            #[cfg(test)]
            reads: Default::default(),
        }
    }

    /// Exposes the underlying [`LocalCoreClient`].
    pub fn inner(&self) -> &LocalCoreClient {
        &self.inner
    }

    /// Current connection lifecycle state (including reconnect `generation`).
    pub fn state(&self) -> ConnectionState {
        self.inner.state()
    }

    /// Subscribes to all Core events, state transitions, and explicit
    /// `LocalCoreEvent::ResyncRequired { lagged }` signals.
    pub fn subscribe_events(&self) -> FilteredEventReceiver {
        self.inner.subscribe_events()
    }

    /// Sends `core.ping` on the high-priority control write lane.
    pub async fn ping(&self, probe_host: bool) -> Result<CorePingResult, LocalCoreError> {
        self.call::<peer_contract::registry::CorePing>(&peer_contract::wire::Ping { probe_host })
            .await
    }

    /// Immediately probes liveness (for example on OS sleep/wake).
    pub async fn probe_now(&self) -> Result<(), LocalCoreError> {
        self.inner.probe_now().await
    }

    /// Verifies cached macOS `.app` bundle fingerprint in O(1) or re-verifies and
    /// calls `core.rebindBundle` on runtime relocation.
    pub async fn verify_or_rebind_bundle(&self) -> Result<BundleRebindOutcome, LocalCoreError> {
        self.inner.verify_or_rebind_bundle().await
    }

    /// Reads persisted settings (`settings.get`), projected for the settings view.
    pub async fn get_settings(&self) -> Result<SettingsSnapshot, LocalCoreError> {
        let raw = self
            .call::<peer_contract::registry::SettingsGet>(&peer_contract::wire::Empty {})
            .await?;
        Ok(SettingsSnapshot::from(raw))
    }

    /// Reads the full typed settings record (`settings.get`).
    pub async fn get_settings_raw(
        &self,
    ) -> Result<peer_contract::responses::UserSettings, LocalCoreError> {
        self.call::<peer_contract::registry::SettingsGet>(&peer_contract::wire::Empty {})
            .await
    }

    /// Persists the selected Frost v2 appearance mode (`settings.update`).
    pub async fn update_appearance_mode(
        &self,
        mode: SettingsAppearanceMode,
    ) -> Result<SettingsSnapshot, LocalCoreError> {
        let appearance = self.appearance_patch(mode, None).await?;
        let raw = self
            .update_settings_patch(json!({ "appearance": appearance }))
            .await?;
        Ok(SettingsSnapshot::from(raw))
    }
    // Core merges only top-level keys. Preserve other clients' appearance preferences.
    pub(crate) async fn appearance_patch(
        &self,
        mode: SettingsAppearanceMode,
        opacity: Option<u8>,
    ) -> Result<Value, LocalCoreError> {
        let raw = self.get_settings_raw().await?;
        let mut appearance = match raw.appearance {
            Some(peer_contract::responses::AppearanceSetting::Options(values)) => values,
            _ => Default::default(),
        };
        use peer_contract::params::AppearancePreference;
        appearance.insert(
            "mode".into(),
            AppearancePreference::Text(
                match mode {
                    SettingsAppearanceMode::Light => "light",
                    SettingsAppearanceMode::Dark => "dark",
                    SettingsAppearanceMode::System => "system",
                }
                .into(),
            ),
        );
        if let Some(opacity) = opacity {
            appearance.insert(
                "glassOpacity".into(),
                AppearancePreference::Number(opacity.clamp(40, 100).into()),
            );
        }
        Ok(json!(appearance))
    }

    /// Keep the owner RPC scoped to the requested registration and operation.
    pub async fn bot_roster(
        &self,
        ws: &str,
    ) -> Result<peer_contract::responses::RosterViewResult, LocalCoreError> {
        use peer_contract::registry::{PROJECT_BOT_ROSTER_GET, ProjectBotRosterGet};
        let view = self
            .call::<ProjectBotRosterGet>(&peer_contract::wire::Workspace {
                workspace_id: ws.to_owned(),
            })
            .await?;
        if !view.ok
            || view.workspace_id.as_deref() != Some(ws)
            || view.registration_id.as_deref().is_none_or(str::is_empty)
            || view.revision.is_none()
            || view.items.is_none()
            || view.allow_chat_roster_edit.is_none()
        {
            return Err(decode::invalid(
                PROJECT_BOT_ROSTER_GET,
                "invalid roster snapshot",
            ));
        }
        Ok(view)
    }

    pub async fn patch_bot_roster(
        &self,
        req: &peer_contract::responses::RosterPatchParams,
    ) -> Result<peer_contract::responses::RosterPatchResult, LocalCoreError> {
        use peer_contract::registry::{PROJECT_BOT_ROSTER_PATCH, ProjectBotRosterPatch};
        use peer_contract::responses::{RosterEdit, RosterPatchResult};
        let result = self.call::<ProjectBotRosterPatch>(req).await?;
        if let RosterPatchResult::Committed(r) = &result
            && (!r.ok
                || r.workspace_id != req.workspace_id
                || r.registration_id != req.registration_id
                || r.operation_id != req.operation_id
                || !match &req.edit {
                    RosterEdit::Upsert { item } => {
                        matches!(r.action.as_str(), "add" | "update")
                            && r.profile_id.as_ref() == Some(&item.id)
                            && json!(r.item) == json!(item)
                    }
                    RosterEdit::Remove { id } => {
                        r.action == "remove"
                            && r.profile_id.as_ref() == Some(id)
                            && r.item.as_ref().is_some_and(|row| row.id == *id)
                    }
                    RosterEdit::SetEditAllowed { allowed } => {
                        r.action == "setEditAllowed" && r.allow_chat_roster_edit == *allowed
                    }
                }
                || r.roster_revision != req.expected_revision.saturating_add(u64::from(r.changed)))
        {
            return Err(decode::invalid(
                PROJECT_BOT_ROSTER_PATCH,
                "unmatched roster receipt",
            ));
        }
        Ok(result)
    }

    /// Lists all configured Project Agent Bots (`project.bot.list`).
    pub async fn list_bots(&self) -> Result<BotListResponse, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectBotList>(&Default::default())
            .await
    }

    /// Ensures the global `Peer` Bot exists (`project.bot.ensureGlobal`).
    pub async fn ensure_global_bot(&self) -> Result<BotMutationResponse, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectBotEnsureGlobal>(&peer_contract::wire::Empty {})
            .await
    }

    /// Creates a managed Bot (`project.bot.create`).
    pub async fn create_managed_bot(
        &self,
        display_name: &str,
    ) -> Result<BotMutationResponse, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectBotCreate>(&peer_contract::wire::CreateBot {
            kind: "managed".into(),
            display_name: display_name.into(),
            folder_path: None,
            start_familiarize: None,
        })
        .await
    }

    /// Deletes a non-global Bot (`project.bot.delete`).
    pub async fn delete_bot(
        &self,
        workspace_id: &str,
    ) -> Result<BotMutationResponse, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectBotDelete>(&peer_contract::wire::Workspace {
            workspace_id: workspace_id.into(),
        })
        .await
    }

    /// Reads Global Bot visibility / pin preferences (`project.bot.globalPreferences.get`).
    pub async fn get_global_preferences(&self) -> Result<GlobalBotPreferences, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectBotGlobalPreferencesGet>(
            &peer_contract::wire::Empty {},
        )
        .await
    }

    /// Updates Global Bot visibility / pin preferences (`project.bot.globalPreferences.update`).
    pub async fn update_global_preferences(
        &self,
        visible: Option<bool>,
        pinned: Option<bool>,
    ) -> Result<GlobalBotPreferences, LocalCoreError> {
        // ADR 146: only the Core's opaque revision authorizes this patch.
        let current = self.get_global_preferences().await?;
        let Some(peer_contract::events::WireRevision::Digest(expected_revision)) =
            current.revision.filter(|_| current.ok)
        else {
            return Err(LocalCoreError::Protocol {
                message: "project.bot.globalPreferences.get: missing revision".into(),
            });
        };
        let saved = self
            .call::<peer_contract::registry::ProjectBotGlobalPreferencesUpdate>(
                &peer_contract::params::ProjectBotGlobalPreferencesUpdateParams {
                    visible,
                    pinned,
                    expected_revision,
                },
            )
            .await?;
        if saved.ok {
            Ok(saved)
        } else {
            // A rejected patch has no trustworthy preference fields. Refresh
            // once, without issuing a second write against a changed revision.
            self.get_global_preferences().await
        }
    }

    /// Lists multi-Bot group chats (`group.chat.list`), gracefully returning an
    /// empty list if the domain is empty or unavailable.
    pub async fn list_groups(&self) -> Result<GroupChatListResponse, LocalCoreError> {
        self.call::<peer_contract::registry::GroupChatList>(&peer_contract::wire::Empty {})
            .await
    }

    /// Reads an uploaded custom Bot photo avatar (`project.profile.readAvatar`).
    pub async fn read_avatar(
        &self,
        workspace_id: &str,
    ) -> Result<ReadAvatarResponse, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectProfileReadAvatar>(
            &peer_contract::wire::Workspace {
                workspace_id: workspace_id.into(),
            },
        )
        .await
    }

    /// Reads the canonical v10 Bot projection (`project.bot.readProjectionV1`).
    pub async fn read_projection_v1(
        &self,
        req: &ReadProjectionRequest,
    ) -> Result<ProjectionSnapshot, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectBotReadProjectionV1>(req)
            .await
            .and_then(decode::projection)
    }

    /// Lists registered workspaces (`workspace.list`).
    pub async fn list_workspaces(&self) -> Result<Vec<WorkspaceSummary>, LocalCoreError> {
        let raw = self
            .call::<peer_contract::registry::WorkspaceList>(&peer_contract::wire::Empty {})
            .await?;
        use peer_contract::responses::WorkspaceDirectory;
        let entries = match raw {
            WorkspaceDirectory::Current(index) => index.workspaces,
            WorkspaceDirectory::Legacy(rows) => rows,
            WorkspaceDirectory::Other(_) => {
                return Err(decode::invalid(
                    peer_contract::registry::WORKSPACE_LIST,
                    "invalid workspace index",
                ));
            }
        };
        Ok(entries
            .into_iter()
            .map(|ws| WorkspaceSummary {
                id: ws.id,
                path: ws.path,
                name: ws.name,
            })
            .collect())
    }

    /// Sends a high-priority control-plane request (preempting queued normal bulk frames via
    /// `LocalCoreClient`'s priority control lane with a tight 5-second bound).
    pub async fn call_control<E: peer_contract::RpcEndpoint>(
        &self,
        req: &E::Request,
    ) -> Result<E::Response, LocalCoreError> {
        let params = serde_json::to_value(req).map_err(|err| LocalCoreError::Protocol {
            message: format!("{} request: {err}", E::METHOD),
        })?;
        decode::response::<E>(
            self.inner
                .request_with_timeout(E::METHOD, params, Duration::from_secs(5))
                .await?,
        )
    }

    /// Cancels an active Bot generation on the high-priority control write lane.
    pub async fn stop_response(
        &self,
        workspace_id: &str,
    ) -> Result<peer_contract::responses::BotStopped, LocalCoreError> {
        self.call_control::<peer_contract::registry::ProjectBotStopResponse>(
            &peer_contract::params::ProjectBotStopResponseParams {
                workspace_id: Some(workspace_id.into()),
                turn_id: None,
            },
        )
        .await
    }

    /// Cancels a specific active Bot turn on the high-priority control write lane.
    pub async fn stop_turn(
        &self,
        workspace_id: &str,
        turn_id: &str,
    ) -> Result<peer_contract::responses::BotStopped, LocalCoreError> {
        self.call_control::<peer_contract::registry::ProjectBotStopResponse>(
            &peer_contract::params::ProjectBotStopResponseParams {
                workspace_id: Some(workspace_id.into()),
                turn_id: Some(turn_id.into()),
            },
        )
        .await
    }

    /// Cancels a delegated work session on the high-priority control write lane.
    pub async fn cancel_session(
        &self,
        workspace_id: &str,
        session_id: &str,
    ) -> Result<peer_contract::responses::BotSessionCancelled, LocalCoreError> {
        self.call_control::<peer_contract::registry::ProjectBotCancelSession>(
            &peer_contract::params::ProjectBotCancelSessionParams {
                workspace_id: Some(workspace_id.into()),
                session_id: Some(session_id.into()),
                reason: Some("user_cancel".into()),
            },
        )
        .await
    }

    /// Reads paginated conversation messages & quiet orchestration feed (`project.bot.readConversation`).
    pub async fn read_conversation(
        &self,
        req: &ReadConversationRequest,
    ) -> Result<ReadConversationResponse, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectBotReadConversation>(req)
            .await
            .map(conversation::decode_read_conversation)
    }

    /// Submits a human message with optional quote, attachments, or runtime override (`project.bot.submitInput`).
    pub async fn submit_input(
        &self,
        req: &SubmitInputRequest,
    ) -> Result<SubmitInputResponse, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectBotSubmitInput>(req)
            .await
    }

    /// Retries a failed turn in place (`project.bot.retry`).
    pub async fn retry_turn(
        &self,
        workspace_id: &str,
        turn_id: &str,
    ) -> Result<peer_contract::responses::BotRetried, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectBotRetry>(
            &peer_contract::params::ProjectBotRetryParams {
                workspace_id: Some(workspace_id.to_owned()),
                turn_id: Some(turn_id.to_owned()),
                delivery: None,
            },
        )
        .await
    }

    /// Starts a new logical conversation boundary for a Bot (`project.bot.newConversation`).
    pub async fn new_conversation(
        &self,
        workspace_id: &str,
    ) -> Result<peer_contract::responses::ConversationCreated, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectBotNewConversation>(
            &peer_contract::params::ProjectBotNewConversationParams {
                workspace_id: Some(workspace_id.to_owned()),
            },
        )
        .await
    }

    /// Marks a Bot conversation as read (`project.bot.markRead`).
    pub async fn mark_read(
        &self,
        workspace_id: &str,
    ) -> Result<peer_contract::responses::BotRead, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectBotMarkRead>(
            &peer_contract::params::ProjectBotMarkReadParams {
                workspace_id: Some(workspace_id.to_owned()),
            },
        )
        .await
    }

    /// Submits an answer (selected option or free text) for a 「需要你拍板」 decision gate.
    pub async fn answer_decision_gate(
        &self,
        req: &AnswerDecisionRequest,
    ) -> Result<peer_contract::responses::MatterMutation, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectMatterAnswerDecision>(
            &peer_contract::params::ProjectMatterAnswerDecisionParams {
                workspace_id: Some(req.workspace_id.clone()),
                matter_id: Some(req.matter_id.clone()),
                gate_id: Some(req.gate_id.clone()),
                answers: vec![DecisionAnswer {
                    question_id: req.question_id.clone(),
                    option_id: req.option_id.clone(),
                    text: req.text.clone(),
                }],
                ..Default::default()
            },
        )
        .await
    }

    /// Approves or denies a direct tool authorization card (`project.bot.decideApproval`).
    pub async fn decide_approval(
        &self,
        req: &DecideApprovalRequest,
    ) -> Result<peer_contract::responses::ApprovalDecision, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectBotDecideApproval>(req)
            .await
    }

    /// Confirms or revokes an obligation grant card (`project.bot.decideObligation`).
    pub async fn decide_obligation(
        &self,
        req: &DecideObligationRequest,
    ) -> Result<peer_contract::responses::ObligationDecision, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectBotDecideObligation>(req)
            .await
    }

    /// Executes a handoff card action (`project.bot.actHandoffCard`).
    pub async fn act_handoff_card(
        &self,
        workspace_id: &str,
        handoff_id: &str,
        action: &str,
    ) -> Result<peer_contract::responses::HandoffAction, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectBotActHandoffCard>(
            &peer_contract::params::ProjectBotActHandoffCardParams {
                workspace_id: Some(workspace_id.to_owned()),
                handoff_id: Some(handoff_id.to_owned()),
                action: Some(action.to_owned()),
            },
        )
        .await
    }

    /// Reads an offline inline canvas document referenced by `::peer-canvas{file="..."}`.
    pub async fn read_inline_canvas(
        &self,
        req: &ReadInlineCanvasRequest,
    ) -> Result<ReadInlineCanvasResponse, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectInlineCanvasRead>(req)
            .await
    }

    /// Reads the dynamic runtime engine, model, and reasoning-effort catalog from Peer Core
    /// (`runtime.list`, `runtime.instances.list`, `runtime.manifests.list`, `classic.llm.catalog`,
    /// `classic.llm.providers.groups`, and `runtime.instances.probe({ all: true })`).
    ///
    /// Zero models hardcoded and zero raw UUIDs surfaced as display names.
    pub async fn load_runtime_catalog(&self) -> Result<RuntimeCatalogState, LocalCoreError> {
        let (
            list_res,
            instances_res,
            manifests_res,
            llm_catalog_res,
            llm_groups_res,
            all_probes_res,
        ) = tokio::join!(
            self.call::<peer_contract::registry::RuntimeList>(&peer_contract::wire::Empty {}),
            self.call::<peer_contract::registry::RuntimeInstancesList>(
                &peer_contract::wire::Empty {}
            ),
            self.call::<peer_contract::registry::RuntimeManifestsList>(
                &peer_contract::wire::Empty {}
            ),
            self.call::<peer_contract::registry::ClassicLlmCatalog>(&peer_contract::wire::Empty {}),
            self.call::<peer_contract::registry::ClassicLlmProvidersGroups>(
                &peer_contract::wire::Empty {}
            ),
            self.call::<peer_contract::registry::RuntimeInstancesProbe>(
                &peer_contract::params::RuntimeInstancesProbeParams {
                    all: Some(true),
                    instance_id: None,
                },
            ),
        );
        let mut probes = Vec::new();
        if let Ok(all_p) = all_probes_res {
            probes.extend(
                all_p
                    .probes
                    .into_iter()
                    .map(peer_contract::responses::ProbeResult::from),
            );
        } else {
            let probe = async |kind: &str| {
                self.call::<peer_contract::registry::RuntimeProbe>(
                    &peer_contract::params::RuntimeProbeParams {
                        kind: Some(kind.to_owned()),
                    },
                )
                .await
            };
            let (peer_probe, codex_probe, claude_probe) =
                tokio::join!(probe("peer"), probe("codex"), probe("claude_code"));
            for v in [peer_probe, codex_probe, claude_probe]
                .into_iter()
                .flatten()
            {
                probes.push(v);
            }
        }
        Ok(decode_runtime_catalog_with_llm(
            list_res.ok().as_ref(),
            instances_res.ok().as_ref(),
            manifests_res.ok().as_ref(),
            &probes,
            llm_catalog_res.ok().as_deref(),
            llm_groups_res.ok().as_deref(),
        ))
    }

    /// Switches engine/model/reasoning-effort seamlessly in place without locking or splitting
    /// the conversation (`project.conversation.setRuntime`).
    pub async fn set_conversation_runtime(
        &self,
        req: &SetConversationRuntimeRequest,
    ) -> Result<peer_contract::responses::RuntimeSelected, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectConversationSetRuntime>(req)
            .await
    }

    /// Reads workspace execution permission access policy (`project.access.read`).
    pub async fn read_access_policy(
        &self,
        workspace_id: &str,
    ) -> Result<WorkspaceAccessLevel, LocalCoreError> {
        let raw = self
            .call::<peer_contract::registry::ProjectAccessRead>(&peer_contract::wire::Workspace {
                workspace_id: workspace_id.into(),
            })
            .await?;
        let level = raw
            .access_level
            .or_else(|| raw.policy.and_then(|p| p.access_level))
            .or(raw.level);
        let level_str = level.as_deref().unwrap_or("session_only");
        Ok(WorkspaceAccessLevel::from_api_str(level_str))
    }

    /// Updates workspace execution permission access level (`project.access.update`).
    pub async fn update_access_policy(
        &self,
        workspace_id: &str,
        level: WorkspaceAccessLevel,
        expected_revision: u64,
    ) -> Result<peer_contract::wire::AccessLevel, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectAccessUpdate>(
            &peer_contract::params::ProjectAccessUpdateParams {
                workspace_id: Some(workspace_id.to_owned()),
                access_level: Some(level.as_api_str().to_owned()),
                expected_revision: Some(expected_revision),
            },
        )
        .await
    }

    pub async fn access_revision(
        &self,
        id: &str,
    ) -> Result<(WorkspaceAccessLevel, u64), LocalCoreError> {
        let raw = self
            .call::<peer_contract::registry::ProjectAccessRead>(&peer_contract::wire::Workspace {
                workspace_id: id.into(),
            })
            .await?;
        let policy = raw.policy.ok_or_else(|| LocalCoreError::Protocol {
            message: "Access policy unavailable".into(),
        })?;
        if !raw.ok || policy.workspace_id.as_deref() != Some(id) {
            return Err(LocalCoreError::Protocol {
                message: "Access policy identity mismatch".into(),
            });
        }
        let rev = policy.revision.ok_or_else(|| LocalCoreError::Protocol {
            message: "Access policy revision missing".into(),
        })?;
        let level = raw.access_level.or(policy.access_level).or(raw.level);
        Ok((
            WorkspaceAccessLevel::from_api_str(level.as_deref().unwrap_or("ask_before_local")),
            rev,
        ))
    }

    /// Queries Git worktrees and default baseline branches (`project.git.overview`).
    pub async fn git_overview(
        &self,
        workspace_id: &str,
    ) -> Result<GitOverviewState, LocalCoreError> {
        let raw = self
            .call::<peer_contract::registry::ProjectGitOverview>(
                &peer_contract::params::ProjectGitOverviewParams {
                    workspace_id: Some(workspace_id.to_owned()),
                },
            )
            .await?;
        Ok(decode_git_overview(raw))
    }

    /// Lists candidate baseline branches for a repo (`project.git.branches`).
    pub async fn git_branches(
        &self,
        workspace_id: &str,
        repo_key: &str,
    ) -> Result<Vec<String>, LocalCoreError> {
        let raw = self
            .call::<peer_contract::registry::ProjectGitBranches>(
                &peer_contract::params::ProjectGitBranchesParams {
                    workspace_id: Some(workspace_id.to_owned()),
                    repo_key: Some(repo_key.to_owned()),
                },
            )
            .await?;
        Ok(raw
            .candidates
            .unwrap_or_default()
            .into_iter()
            .map(|branch| short_branch_name(&branch.name))
            .collect())
    }

    /// Records the default baseline branch for future worktrees without mutating the main
    /// repository checkout (`project.git.set_default_base`).
    pub async fn git_set_default_base(
        &self,
        workspace_id: &str,
        repo_key: &str,
        base_ref: &str,
    ) -> Result<peer_contract::responses::DefaultBase, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectGitSetDefaultBase>(
            &peer_contract::params::ProjectGitSetDefaultBaseParams {
                workspace_id: Some(workspace_id.to_owned()),
                repo_key: Some(repo_key.to_owned()),
                base_ref: Some(base_ref.to_owned()),
            },
        )
        .await
    }

    /// Requests an ADR 115 ghost input prediction (`input_prediction.request`).
    pub async fn request_input_prediction(
        &self,
        req: &InputPredictionRequest,
    ) -> Result<Option<InputPredictionCandidate>, LocalCoreError> {
        let raw = self
            .call::<peer_contract::registry::RequestInputPrediction>(req)
            .await?;
        Ok(runtime::decode_input_prediction(
            &req.request_id,
            req.draft_version,
            raw,
        ))
    }

    /// Cancels an in-flight input prediction (`input_prediction.cancel`).
    pub async fn cancel_input_prediction(
        &self,
        composer_instance_id: &str,
    ) -> Result<peer_contract::responses::PredictionCancelled, LocalCoreError> {
        self.call::<peer_contract::registry::InputPredictionCancel>(
            &peer_contract::params::InputPredictionCancelParams {
                composer_instance_id: Some(composer_instance_id.to_owned()),
            },
        )
        .await
    }

    /// Reads paginated multi-Bot group chat events (`group.chat.window`).
    pub async fn read_group_window(
        &self,
        group_chat_id: &str,
        before_cursor: Option<&str>,
        after_seq: Option<u64>,
        limit: usize,
    ) -> Result<GroupWindowResponse, LocalCoreError> {
        self.call::<peer_contract::registry::GroupChatWindow>(
            &peer_contract::wire::GroupWindowRequest {
                group_chat_id: group_chat_id.into(),
                before_cursor: before_cursor.map(String::from),
                after_seq,
                limit,
            },
        )
        .await
        .map(decode_group_window)
    }

    /// Creates a new 2–6 member multi-Bot group chat (`group.chat.create`).
    pub async fn create_group_chat(
        &self,
        req: &CreateGroupChatRequest,
    ) -> Result<GroupMutationResponse, LocalCoreError> {
        self.call::<peer_contract::registry::GroupChatCreate>(req)
            .await
    }

    /// Updates a multi-Bot group chat's title, description, or members (`group.chat.update`).
    pub async fn update_group_chat(
        &self,
        req: &UpdateGroupChatRequest,
    ) -> Result<GroupMutationResponse, LocalCoreError> {
        self.call::<peer_contract::registry::GroupChatUpdate>(req)
            .await
    }

    /// Archives/deletes a multi-Bot group chat (`group.chat.archive`).
    pub async fn archive_group_chat(
        &self,
        req: &ArchiveGroupChatRequest,
    ) -> Result<GroupMutationResponse, LocalCoreError> {
        self.call::<peer_contract::registry::GroupChatArchive>(req)
            .await
    }

    /// Sends a message with structured `@mention` targets into a group chat (`group.chat.send`).
    pub async fn send_group_message(
        &self,
        req: &SendGroupChatRequest,
    ) -> Result<peer_contract::responses::GroupSent, LocalCoreError> {
        self.call::<peer_contract::registry::GroupChatSend>(req)
            .await
    }

    /// High-priority cancel for an active multi-Bot group turn (`group.chat.cancel`).
    pub async fn cancel_group_turn(
        &self,
        req: &CancelGroupTurnRequest,
    ) -> Result<peer_contract::responses::GroupCancelled, LocalCoreError> {
        self.call_control::<peer_contract::registry::GroupChatCancel>(req)
            .await
    }

    /// Hydrates a complete idempotent bootstrap snapshot (used on initial connect,
    /// reconnect generation bump, and `ResyncRequired`).
    pub async fn bootstrap(&self) -> Result<BootstrapSnapshot, LocalCoreError> {
        self.read_roster(false).await
    }

    async fn read_roster(&self, initial: bool) -> Result<BootstrapSnapshot, LocalCoreError> {
        let (server_version, daemon_pid, connection_generation) = match self.state() {
            ConnectionState::Connected {
                generation,
                pid,
                server_version,
                ..
            } => (server_version, pid, generation),
            _ => {
                let init = self.inner.initialize_result();
                let ver = init
                    .as_ref()
                    .map(|i| i.server.version.clone())
                    .unwrap_or_default();
                let pid = init.as_ref().map(|i| i.pid).unwrap_or(0);
                (ver, pid, 0)
            }
        };

        let request = peer_contract::params::ProjectBotListParams {
            initial_roster: initial.then_some(true),
        };
        let (settings_res, bots_res, groups_res, prefs_res, workspaces_res) = tokio::join!(
            self.get_settings(),
            self.call::<peer_contract::registry::ProjectBotList>(&request),
            async {
                // The group store has its own recovery barrier. The daemon
                // worker refreshes it after publishing the first frame.
                if initial {
                    None
                } else {
                    self.list_groups().await.ok()
                }
            },
            self.get_global_preferences(),
            self.list_workspaces(),
        );

        let settings = match settings_res {
            Err(LocalCoreError::Protocol { .. }) if initial => SettingsSnapshot::default(),
            other => other?,
        };
        let workspaces = workspaces_res.unwrap_or_default();
        let ws_paths: HashMap<&str, &str> = workspaces
            .iter()
            .map(|w| (w.id.as_str(), w.path.as_str()))
            .collect();

        let roster = bots_res?;
        if initial && !roster.ok {
            return Err(LocalCoreError::Protocol {
                message: "Roster unavailable".into(),
            });
        }
        let mut bots = roster.items;
        for bot in &mut bots {
            if bot.path.trim().is_empty()
                && let Some(path) = ws_paths.get(bot.workspace_id.as_str())
            {
                bot.path = (*path).to_owned();
            }
        }

        let groups = groups_res.map(|r| r.items).unwrap_or_default();
        let global_preferences = prefs_res.unwrap_or_default();

        Ok(BootstrapSnapshot {
            server_version,
            daemon_pid,
            connection_generation,
            settings,
            bots,
            groups,
            global_preferences,
            workspaces,
        })
    }

    // ── Wave 3: Matter Detail, Collaboration, Runs, Worktree Handoff & Closing ──

    /// Lists Matters in a workspace (`project.matter.list`).
    pub async fn matter_list(
        &self,
        workspace_id: &str,
    ) -> Result<peer_contract::wire::MatterList, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectMatterList>(
            &peer_contract::params::ProjectMatterListParams {
                workspace_id: Some(workspace_id.to_owned()),
                version: Some(1),
                page: None,
            },
        )
        .await
    }

    /// Reads complete Matter details (`project.matter.get`), including runs and paginated events.
    pub async fn matter_get(
        &self,
        req: &MatterGetRequest,
    ) -> Result<Option<MatterDetailSnapshot>, LocalCoreError> {
        let params = Versioned::new(MatterQuery {
            workspace_id: req.workspace_id.clone(),
            matter_id: req.matter_id.clone(),
            page: DetailPage {
                after_seq: req.after_seq,
                activity_limit: req.activity_limit,
                run_limit: req.run_limit,
                activity_cursor: None,
            },
        });
        let raw = self
            .call::<peer_contract::registry::ProjectMatterGet>(&params)
            .await?;
        Ok(decode_matter_detail(&req.workspace_id, raw))
    }

    /// Reads a Matter collaboration artifact such as `spec.md`, `report.md`, or `diff.json`
    /// (`project.matter.read_artifact`).
    pub async fn matter_read_artifact(
        &self,
        req: &MatterReadArtifactRequest,
    ) -> Result<String, LocalCoreError> {
        let result = self
            .call::<peer_contract::registry::ProjectMatterReadArtifact>(&Versioned::new(
                req.clone(),
            ))
            .await?;
        result.text.ok_or_else(|| LocalCoreError::Protocol {
            message: result
                .code
                .unwrap_or_else(|| "Missing artifact text".into()),
        })
    }

    /// Reads paginated collaboration & decision events (`project.matter.events`).
    pub async fn matter_events(
        &self,
        workspace_id: &str,
        matter_id: &str,
        after_seq: i64,
        limit: u32,
    ) -> Result<Vec<MatterCollaborationEvent>, LocalCoreError> {
        let raw = self
            .call::<peer_contract::registry::ProjectMatterEvents>(
                &peer_contract::params::ProjectMatterEventsParams {
                    workspace_id: workspace_id.into(),
                    matter_id: matter_id.into(),
                    after_seq,
                    limit,
                    version: 1,
                },
            )
            .await?;
        Ok(decode_matter_events(raw))
    }

    /// Exports a full Matter Markdown dossier (`project.matter.export_markdown`).
    pub async fn matter_export_markdown(
        &self,
        workspace_id: &str,
        matter_id: &str,
    ) -> Result<String, LocalCoreError> {
        let result = self
            .call::<peer_contract::registry::ProjectMatterExportMarkdown>(
                &peer_contract::params::ProjectMatterExportMarkdownParams {
                    workspace_id: Some(workspace_id.into()),
                    matter_id: Some(matter_id.into()),
                    version: Some(1),
                },
            )
            .await?;
        result.markdown.ok_or_else(|| LocalCoreError::Protocol {
            message: result.code.unwrap_or_else(|| "Missing export".into()),
        })
    }

    /// Previews closing requirements & active blockers (`project.matter.close_preview`).
    pub async fn matter_close_preview(
        &self,
        workspace_id: &str,
        matter_id: &str,
    ) -> Result<MatterClosePreviewResponse, LocalCoreError> {
        let raw = self
            .call::<peer_contract::registry::ProjectMatterClosePreview>(
                &peer_contract::params::ProjectMatterClosePreviewParams {
                    workspace_id: Some(workspace_id.to_owned()),
                    matter_id: Some(matter_id.to_owned()),
                    version: Some(1),
                },
            )
            .await?;
        Ok(decode_close_preview(raw))
    }

    /// Closes a Matter normally once closing blockers are cleared (`project.matter.close`).
    pub async fn matter_close(
        &self,
        req: &MatterCloseRequest,
    ) -> Result<peer_contract::responses::MatterMutation, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectMatterClose>(&Versioned::new(req.clone()))
            .await
    }

    /// Force-closes a Matter while preserving all active closing blockers in the audit log
    /// (`project.matter.force_close`).
    pub async fn matter_force_close(
        &self,
        req: &MatterForceCloseRequest,
    ) -> Result<peer_contract::responses::MatterMutation, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectMatterForceClose>(&Versioned::new(ForceClose {
            force: true,
            command: req.clone(),
        }))
        .await
    }

    /// Reopens a settled or cancelled Matter (`project.matter.reopen`).
    pub async fn matter_reopen(
        &self,
        workspace_id: &str,
        matter_id: &str,
        revision: u64,
        brief_revision: Option<u64>,
        operation_id: &str,
        reason: &str,
    ) -> Result<peer_contract::responses::MatterMutation, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectMatterReopen>(
            &peer_contract::params::ProjectMatterReopenParams {
                workspace_id: Some(workspace_id.into()),
                matter_id: Some(matter_id.into()),
                revision: Some(revision),
                brief_revision,
                operation_id: Some(operation_id.into()),
                reason: Some(reason.into()),
                version: Some(1),
            },
        )
        .await
    }

    /// Requests a revision pass on a Matter (`project.matter.request_revision`).
    pub async fn matter_request_revision(
        &self,
        req: &MatterRequestRevisionRequest,
    ) -> Result<peer_contract::responses::MatterMutation, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectMatterRequestRevision>(&Versioned::new(
            req.clone(),
        ))
        .await
    }

    /// Hands off Matter execution to another configured runtime engine (`project.matter.handoff_runtime`).
    pub async fn matter_handoff_runtime(
        &self,
        req: &MatterHandoffRuntimeRequest,
    ) -> Result<peer_contract::responses::MatterMutation, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectMatterHandoffRuntime>(&Versioned::new(
            req.clone(),
        ))
        .await
    }

    /// Resolves managed worktree delivery / integration / conflict actions (`project.worktree.handoff_resolve`).
    pub async fn worktree_handoff_resolve(
        &self,
        req: &MatterWorktreeHandoffRequest,
    ) -> Result<peer_contract::responses::WorktreeResolution, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectWorktreeHandoffResolve>(
            &peer_contract::params::ProjectWorktreeHandoffResolveParams {
                workspace_id: req.workspace_id.clone(),
                matter_id: req.matter_id.clone(),
                operation_id: req.operation_id.clone(),
                action: req.action.clone(),
                cleanup_worktree: Some(req.cleanup_worktree),
            },
        )
        .await
    }

    /// Retries Matter finalization follow-up (`project.matter.retry_finalization`).
    pub async fn matter_retry_finalization(
        &self,
        workspace_id: &str,
        matter_id: &str,
        operation_id: &str,
    ) -> Result<peer_contract::responses::MatterMutation, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectMatterRetryFinalization>(
            &peer_contract::params::ProjectMatterRetryFinalizationParams {
                workspace_id: Some(workspace_id.to_owned()),
                matter_id: Some(matter_id.to_owned()),
                operation_id: Some(operation_id.to_owned()),
                version: Some(1),
            },
        )
        .await
    }

    // ── Wave 3: Workbench FS, External Preview Gate, Git, Pages, ResourceEdit & OpenUI ──

    /// Lists entries in a workspace directory (`fs.read_dir`).
    pub async fn fs_read_dir(
        &self,
        abs_path: &str,
        workspace_root: Option<&str>,
    ) -> Result<ReadDirResponse, LocalCoreError> {
        let dir = self
            .call::<peer_contract::registry::FsReadDir>(&peer_contract::params::FsReadDirParams {
                abs_path: Some(abs_path.into()),
                workspace_root: workspace_root.map(str::to_owned),
                document_reference: None,
            })
            .await?;
        Ok(workbench::decode_read_dir(
            dir,
            workspace_root.unwrap_or(abs_path),
        ))
    }

    /// Reads a scoped workspace file or approved external preview file (`file.read`).
    pub async fn file_read(
        &self,
        abs_path: &str,
        workspace_root: Option<&str>,
        preview_token: Option<&str>,
    ) -> Result<ReadFileResponse, LocalCoreError> {
        let file = self
            .call::<peer_contract::registry::FileRead>(
                &peer_contract::params::FileReadParams::File(peer_contract::params::FileLookup {
                    abs_path: abs_path.into(),
                    workspace_root: workspace_root.map(str::to_owned),
                    preview_token: preview_token.map(str::to_owned),
                }),
            )
            .await?;
        Ok(workbench::decode_file_read(file))
    }

    /// Requests or confirms a one-time external read-only preview token (`file.request_preview`).
    pub async fn file_request_preview(
        &self,
        workspace_id: &str,
        conversation_id: &str,
        path: &str,
        challenge: Option<&str>,
    ) -> Result<peer_contract::responses::PreviewResult, LocalCoreError> {
        self.call::<peer_contract::registry::FileRequestPreview>(
            &peer_contract::params::FileRequestPreviewParams {
                sender_id: "nsh-workbench".into(),
                conversation_id: conversation_id.into(),
                challenge: challenge.map(str::to_owned),
                reference: peer_contract::params::FileReference {
                    workspace_link: None,
                    workspace_id: workspace_id.into(),
                    path: path.into(),
                    kind: "file".into(),
                },
            },
        )
        .await
    }

    /// Reads Git diff patch for a workspace file (`git.diff`).
    pub async fn git_diff(
        &self,
        workspace_root: &str,
        rel_path: Option<&str>,
        comparison: Option<&str>,
    ) -> Result<String, LocalCoreError> {
        let raw = self
            .call::<peer_contract::registry::GitDiff>(&peer_contract::params::GitDiffParams {
                workspace_root: Some(workspace_root.into()),
                rel_path: rel_path.map(str::to_owned),
                comparison: comparison.map(str::to_owned),
                document_reference: None,
            })
            .await?;
        Ok(raw.diff_text.unwrap_or_default())
    }

    /// Reads Git diff patch across a commit range (`git.diff_range`).
    pub async fn git_diff_range(
        &self,
        workspace_root: &str,
        from_ref: &str,
        to_ref: Option<&str>,
    ) -> Result<String, LocalCoreError> {
        let raw = self
            .call::<peer_contract::registry::GitDiffRange>(
                &peer_contract::params::GitDiffRangeParams {
                    workspace_root: Some(workspace_root.into()),
                    from_ref: Some(from_ref.into()),
                    to_ref: to_ref.map(str::to_owned),
                },
            )
            .await?;
        Ok(raw.diff_text.unwrap_or_default())
    }

    /// Reads project Git status summary (`project.git.status`).
    pub async fn project_git_status(
        &self,
        workspace_id: &str,
    ) -> Result<peer_contract::responses::GitStatus, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectGitStatus>(
            &peer_contract::params::ProjectGitStatusParams {
                workspace_id: Some(workspace_id.to_owned()),
            },
        )
        .await
    }

    /// Lists versioned Pages (`page.list`).
    pub async fn page_list(
        &self,
        owner_bot_id: Option<&str>,
    ) -> Result<Vec<WorkbenchPageSummary>, LocalCoreError> {
        let raw = self
            .call::<peer_contract::registry::PageList>(&peer_contract::params::PageListParams {
                owner_bot_id: owner_bot_id.map(str::to_owned),
            })
            .await?;
        Ok(decode_page_list(raw))
    }

    /// Reads a Page body at optional historical revision (`page.get`).
    pub async fn page_get(
        &self,
        page_id: &str,
        revision: Option<u64>,
    ) -> Result<peer_contract::responses::PageContent, LocalCoreError> {
        self.call::<peer_contract::registry::PageGet>(&peer_contract::params::PageGetParams {
            page_id: Some(page_id.into()),
            revision,
        })
        .await
    }

    /// Lists revision history for a Page (`page.revisions`).
    pub async fn page_revisions(
        &self,
        page_id: &str,
    ) -> Result<peer_contract::responses::PageHistory, LocalCoreError> {
        self.call::<peer_contract::registry::PageRevisions>(
            &peer_contract::params::PageRevisionsParams {
                page_id: Some(page_id.to_owned()),
            },
        )
        .await
    }

    pub async fn resource_edit_list(
        &self,
        workspace_id: &str,
    ) -> Result<peer_contract::responses::EditList, LocalCoreError> {
        self.checked_request::<peer_contract::registry::ResourceEditList>(json!({"senderId":"nsh-workbench","senderRole":"main","request":{"workspaceId":workspace_id}})).await
    }
    pub async fn interactive_read_state(
        &self,
        workspace_id: &str,
        conversation_id: &str,
        result_id: &str,
        content_version: &str,
    ) -> Result<peer_contract::responses::InteractiveRead, LocalCoreError> {
        self.call::<peer_contract::registry::InteractiveResultsReadState>(
            &peer_contract::params::InteractiveResultsReadStateParams {
                reference: peer_contract::params::ResultReference {
                    owner: peer_contract::params::ResultOwner {
                        workspace_id: workspace_id.into(),
                        conversation_id: conversation_id.into(),
                    },
                    result_id: result_id.into(),
                    content_version: content_version.into(),
                },
            },
        )
        .await
    }

    // ── Wave 4: Settings, Runtimes, Providers, OAuth, Routing, Usage, Security, Remote, Bot Profile, Automations, Skills/MCP, Search ──

    /// Updates arbitrary settings fields (`settings.update`).
    pub async fn update_settings_patch(
        &self,
        patch: Value,
    ) -> Result<peer_contract::responses::UserSettings, LocalCoreError> {
        self.checked_request::<peer_contract::registry::SettingsUpdate>(patch)
            .await
    }

    /// Sets UI display locale (`locale.set`).
    pub async fn set_locale(
        &self,
        locale: &str,
    ) -> Result<peer_contract::responses::SessionLocale, LocalCoreError> {
        self.call::<peer_contract::registry::LocaleSet>(&peer_contract::params::LocaleSetParams {
            locale: Some(locale.to_owned()),
        })
        .await
    }

    /// Reads redacted developer diagnostics (`developer_settings.diagnostics`).
    pub async fn developer_diagnostics(
        &self,
    ) -> Result<peer_contract::responses::DeveloperDiagnostics, LocalCoreError> {
        self.call::<peer_contract::registry::DeveloperSettingsDiagnostics>(
            &peer_contract::wire::Empty {},
        )
        .await
    }

    /// Lists runtime manifests (`runtime.manifests.list`).
    pub async fn runtime_manifests_list(
        &self,
    ) -> Result<peer_contract::wire::ManifestCatalog, LocalCoreError> {
        self.call::<peer_contract::registry::RuntimeManifestsList>(&peer_contract::wire::Empty {})
            .await
    }

    /// Lists runtime instances (`runtime.instances.list`).
    pub async fn runtime_instances_list(
        &self,
    ) -> Result<peer_contract::wire::Instances, LocalCoreError> {
        self.call::<peer_contract::registry::RuntimeInstancesList>(&peer_contract::wire::Empty {})
            .await
    }

    /// Sets default runtime instance (`runtime.instances.setDefault`).
    pub async fn runtime_set_default(
        &self,
        instance_id: &str,
        expected_revision: Option<u64>,
    ) -> Result<peer_contract::runtime_manifest::RuntimeInstanceMutationResult, LocalCoreError>
    {
        self.call::<peer_contract::registry::RuntimeInstancesSetDefault>(
            &peer_contract::params::RuntimeInstancesSetDefaultParams {
                instance_id: Some(instance_id.into()),
                expected_revision,
            },
        )
        .await
    }

    /// Probes all configured & discovered runtime instances (`runtime.instances.probe`).
    pub async fn runtime_instances_probe_all(
        &self,
    ) -> Result<peer_contract::runtime_manifest::RuntimeInstancesProbeResult, LocalCoreError> {
        self.call::<peer_contract::registry::RuntimeInstancesProbe>(
            &peer_contract::params::RuntimeInstancesProbeParams {
                all: Some(true),
                instance_id: None,
            },
        )
        .await
    }

    /// Reads runtime process pool status (`runtime.pool.status`).
    pub async fn runtime_pool_status(
        &self,
    ) -> Result<peer_contract::runtime_manifest::RuntimePoolStatus, LocalCoreError> {
        self.call::<peer_contract::registry::RuntimePoolStatus>(&peer_contract::wire::Empty {})
            .await
    }

    /// Probes a runtime kind (`runtime.probe`).
    pub async fn runtime_probe(
        &self,
        kind: &str,
    ) -> Result<peer_contract::responses::ProbeResult, LocalCoreError> {
        self.call::<peer_contract::registry::RuntimeProbe>(
            &peer_contract::params::RuntimeProbeParams {
                kind: Some(kind.to_owned()),
            },
        )
        .await
    }

    /// Installs a managed runtime (`runtime.install`).
    pub async fn runtime_install(
        &self,
        manifest_id: &str,
        operation_id: &str,
        force_reinstall: bool,
    ) -> Result<peer_contract::responses::InstallOutcome, LocalCoreError> {
        self.call::<peer_contract::registry::RuntimeInstall>(
            &peer_contract::params::RuntimeInstallParams {
                manifest_id: Some(manifest_id.to_owned()),
                operation_id: Some(operation_id.to_owned()),
                force_reinstall: force_reinstall.then_some(true),
            },
        )
        .await
    }

    pub async fn runtime_upsert(
        &self,
        revision: u64,
        instance: peer_contract::runtime_manifest::RuntimeInstanceSettings,
    ) -> Result<peer_contract::runtime_manifest::RuntimeInstanceUpsertResult, LocalCoreError> {
        self.call::<peer_contract::registry::RuntimeInstancesUpsert>(
            &peer_contract::runtime_manifest::RuntimeInstanceUpsertInput {
                expected_revision: Some(revision),
                instance,
            },
        )
        .await
    }

    pub async fn runtime_delete(
        &self,
        revision: u64,
        id: &str,
    ) -> Result<peer_contract::runtime_manifest::RuntimeInstanceMutationResult, LocalCoreError>
    {
        self.call::<peer_contract::registry::RuntimeInstancesDelete>(
            &peer_contract::runtime_manifest::RuntimeInstanceMutationInput {
                expected_revision: Some(revision),
                instance_id: id.to_owned(),
            },
        )
        .await
    }

    pub async fn probe_instance(
        &self,
        id: &str,
    ) -> Result<peer_contract::runtime_manifest::RuntimeInstancesProbeResult, LocalCoreError> {
        self.call::<peer_contract::registry::RuntimeInstancesProbe>(
            &peer_contract::params::RuntimeInstancesProbeParams {
                all: None,
                instance_id: Some(id.to_owned()),
            },
        )
        .await
    }

    /// Releases idle runtime pool processes (`runtime.pool.release`).
    pub async fn runtime_pool_release_all(
        &self,
    ) -> Result<peer_contract::runtime_manifest::RuntimePoolReleaseResult, LocalCoreError> {
        self.call::<peer_contract::registry::RuntimePoolRelease>(
            &peer_contract::params::RuntimePoolReleaseParams { all: Some(true) },
        )
        .await
    }

    /// Lists configured LLM providers (`classic.llm.providers.list`).
    pub async fn llm_providers_list(
        &self,
    ) -> Result<Vec<peer_contract::responses::Provider>, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicLlmProvidersList>(
            &peer_contract::wire::Empty {},
        )
        .await
    }

    /// Lists all configured LLM provider channel groups including empty channels (`classic.llm.providers.groups`).
    pub async fn llm_providers_groups(
        &self,
    ) -> Result<Vec<peer_contract::responses::Provider>, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicLlmProvidersGroups>(
            &peer_contract::wire::Empty {},
        )
        .await
    }

    /// Lists normalized Peer Core model catalog entries (`classic.llm.catalog`).
    pub async fn llm_catalog(
        &self,
    ) -> Result<Vec<peer_contract::model_catalog::ModelCatalogEntry>, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicLlmCatalog>(&peer_contract::wire::Empty {})
            .await
    }

    /// Adds an LLM provider (`classic.llm.providers.add`).
    pub async fn llm_provider_add(
        &self,
        payload: Value,
    ) -> Result<peer_contract::responses::Provider, LocalCoreError> {
        self.checked_request::<peer_contract::registry::ClassicLlmProvidersAdd>(payload)
            .await
    }

    /// Adds a model to an existing provider channel group (`classic.llm.providers.add_model`).
    pub async fn llm_provider_add_model(
        &self,
        group_id: &str,
        patch: Value,
    ) -> Result<Vec<peer_contract::responses::Provider>, LocalCoreError> {
        self.checked_request::<peer_contract::registry::ClassicLlmProvidersAddModel>(
            json!({ "groupId": group_id, "patch": patch }),
        )
        .await
    }

    /// Updates an LLM provider (`classic.llm.providers.update`).
    pub async fn llm_provider_update(
        &self,
        payload: Value,
    ) -> Result<peer_contract::responses::Provider, LocalCoreError> {
        self.checked_request::<peer_contract::registry::ClassicLlmProvidersUpdate>(payload)
            .await
    }

    /// Removes a single LLM model entry (`classic.llm.providers.remove`).
    pub async fn llm_provider_remove(
        &self,
        provider_id: &str,
    ) -> Result<Vec<peer_contract::responses::Provider>, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicLlmProvidersRemove>(
            &peer_contract::params::ClassicLlmProvidersRemoveParams {
                id: Some(provider_id.to_owned()),
            },
        )
        .await
    }

    /// Removes an entire LLM provider channel group (`classic.llm.providers.remove_group`).
    pub async fn llm_provider_remove_group(
        &self,
        group_id: &str,
    ) -> Result<Vec<peer_contract::responses::Provider>, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicLlmProvidersRemoveGroup>(
            &peer_contract::params::ClassicLlmProvidersRemoveGroupParams {
                group_id: Some(group_id.to_owned()),
            },
        )
        .await
    }

    /// Marks one model config entry as the default Peer Core model (`classic.llm.providers.set_default`).
    pub async fn llm_provider_set_default(
        &self,
        provider_id: &str,
    ) -> Result<Vec<peer_contract::responses::Provider>, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicLlmProvidersSetDefault>(
            &peer_contract::params::ClassicLlmProvidersSetDefaultParams {
                id: Some(provider_id.to_owned()),
            },
        )
        .await
    }

    /// Tests LLM provider connectivity (`classic.llm.providers.test`).
    pub async fn llm_provider_test(
        &self,
        provider_id: &str,
    ) -> Result<peer_contract::responses::ProviderTest, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicLlmProvidersTest>(
            &peer_contract::params::ClassicLlmProvidersTestParams {
                id: Some(provider_id.to_owned()),
            },
        )
        .await
    }

    /// Lists / refreshes remote models for a provider channel (`classic.llm.models.list`).
    pub async fn llm_models_list(
        &self,
        provider_id: &str,
        force: bool,
    ) -> Result<peer_contract::responses::ModelsResult, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicLlmModelsList>(
            &peer_contract::params::ClassicLlmModelsListParams {
                id: Some(provider_id.to_owned()),
                force: Some(force),
            },
        )
        .await
    }

    /// Starts an LLM OAuth session (`classic.llm.oauth.start`).
    pub async fn llm_oauth_start(
        &self,
        payload: Value,
    ) -> Result<peer_contract::events::OAuthEvent, LocalCoreError> {
        self.checked_request::<peer_contract::registry::ClassicLlmOauthStart>(payload)
            .await
    }

    /// Cancels a pending LLM OAuth session (`classic.llm.oauth.cancel`).
    pub async fn llm_oauth_cancel(
        &self,
        session_id: Option<&str>,
    ) -> Result<peer_contract::responses::OAuthCancelResult, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicLlmOauthCancel>(
            &peer_contract::params::ClassicLlmOauthCancelParams {
                session_id: session_id.map(str::to_owned),
            },
        )
        .await
    }

    /// Reads pending LLM OAuth state (`classic.llm.oauth.pending`).
    pub async fn llm_oauth_pending(
        &self,
    ) -> Result<Option<peer_contract::events::OAuthEvent>, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicLlmOauthPending>(&peer_contract::wire::Empty {})
            .await
    }

    /// Reads model routing config (`model_routing.get`).
    pub async fn model_routing_get(
        &self,
    ) -> Result<peer_contract::responses::RoutingState, LocalCoreError> {
        self.call::<peer_contract::registry::ModelRoutingGet>(&peer_contract::wire::Empty {})
            .await
    }

    /// Updates model routing config (`model_routing.update`).
    pub async fn model_routing_update(
        &self,
        patch: Value,
    ) -> Result<peer_contract::responses::RoutingState, LocalCoreError> {
        self.checked_request::<peer_contract::registry::ModelRoutingUpdate>(patch)
            .await
    }

    /// Reads four-layer unified usage snapshot (`usage.snapshot`).
    pub async fn usage_snapshot(
        &self,
    ) -> Result<peer_contract::wire::UsageSnapshot, LocalCoreError> {
        self.call::<peer_contract::registry::ReadUsageSnapshot>(
            &peer_contract::params::UsageSnapshotQueryParams::default(),
        )
        .await
    }

    /// Reads classic usage summary stats (`classic.usage.stats`).
    pub async fn usage_stats(&self) -> Result<peer_contract::wire::UsageStats, LocalCoreError> {
        self.usage_stats_refresh(false).await
    }

    /// Reads daily usage activity series (`classic.usage.daily`).
    pub async fn usage_daily(
        &self,
        range: &str,
    ) -> Result<peer_contract::wire::DailyUsage, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicUsageDaily>(
            &peer_contract::params::ClassicUsageDailyParams {
                range: Some(range.to_owned()),
                force_refresh: None,
            },
        )
        .await
    }

    /// Reads ADR 142 channel budget (`classic.usage.channelBudget`).
    pub async fn usage_channel_budget(
        &self,
        group_id: &str,
    ) -> Result<peer_contract::responses::BudgetView, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicUsageChannelBudget>(
            &peer_contract::params::ClassicUsageChannelBudgetParams {
                group_id: Some(group_id.to_owned()),
            },
        )
        .await
    }

    /// Saves ADR 142 channel budget & billing calibration (`classic.usage.saveChannelBudget`).
    pub async fn usage_save_channel_budget(
        &self,
        group_id: &str,
        revision: &str,
        config: Value,
    ) -> Result<peer_contract::responses::BudgetSaved, LocalCoreError> {
        self.checked_request::<peer_contract::registry::ClassicUsageSaveChannelBudget>(json!({
            "groupId": group_id,
            "revision": revision,
            "config": config,
        }))
        .await
    }

    /// Reads Vault summary (`vault.summary`).
    pub async fn vault_summary(
        &self,
    ) -> Result<peer_contract::responses::VaultOverview, LocalCoreError> {
        self.call::<peer_contract::registry::VaultSummary>(&peer_contract::wire::Empty {})
            .await
    }

    /// Reads global rules (`vault.global_rules.get`).
    pub async fn vault_global_rules_get(
        &self,
    ) -> Result<peer_contract::wire::GlobalRules, LocalCoreError> {
        self.call::<peer_contract::registry::VaultGlobalRulesGet>(&peer_contract::wire::Empty {})
            .await
    }

    /// Saves global rules (`vault.global_rules.set`).
    pub async fn vault_global_rules_set(
        &self,
        content: &str,
        expected_revision: Option<&str>,
    ) -> Result<peer_contract::responses::GlobalRulesSaved, LocalCoreError> {
        self.call::<peer_contract::registry::VaultGlobalRulesSet>(
            &peer_contract::params::VaultGlobalRulesSetParams {
                content: content.into(),
                expected_revision: expected_revision
                    .filter(|r| !r.is_empty())
                    .map(str::to_owned),
            },
        )
        .await
    }

    /// Lists Vault standing approval rules (`vault.rules.list`).
    pub async fn vault_rules_list(
        &self,
    ) -> Result<peer_contract::responses::VaultRules, LocalCoreError> {
        self.call::<peer_contract::registry::VaultRulesList>(
            &peer_contract::params::VaultRulesListParams::default(),
        )
        .await
    }

    /// Revokes a standing approval rule (`vault.rules.revoke`).
    pub async fn vault_rule_revoke(
        &self,
        rule_id: &str,
        expected_revision: u64,
        operation_id: &str,
    ) -> Result<peer_contract::responses::RuleRevocation, LocalCoreError> {
        self.call::<peer_contract::registry::VaultRulesRevoke>(
            &peer_contract::params::VaultRulesRevokeParams {
                rule_id: Some(rule_id.to_owned()),
                expected_revision: Some(expected_revision),
                operation_id: Some(operation_id.to_owned()),
            },
        )
        .await
    }

    /// Reads OS execution sandbox baseline status (`sandbox.status`).
    pub async fn sandbox_status(
        &self,
    ) -> Result<peer_contract::responses::SandboxReport, LocalCoreError> {
        self.call::<peer_contract::registry::SandboxStatus>(&peer_contract::wire::Empty {})
            .await
    }

    /// Lists configured OS sandbox hooks (`sandbox.hooks.list`).
    pub async fn sandbox_hooks_list(
        &self,
    ) -> Result<peer_contract::responses::HookLayers, LocalCoreError> {
        self.call::<peer_contract::registry::SandboxHooksList>(&peer_contract::wire::Empty {})
            .await
    }

    /// Reads Computer Use policy (`computerUse.policy.get`).
    pub async fn computer_use_policy_get(
        &self,
    ) -> Result<peer_contract::responses::PolicyResult, LocalCoreError> {
        self.call::<peer_contract::registry::ComputerUsePolicyGet>(
            &peer_contract::params::ComputerUsePolicyGetParams { version: Some(1) },
        )
        .await
    }

    /// Updates Computer Use policy (`computerUse.policy.update`).
    pub async fn computer_use_policy_update(
        &self,
        patch: Value,
    ) -> Result<peer_contract::responses::PolicyResult, LocalCoreError> {
        self.checked_request::<peer_contract::registry::ComputerUsePolicyUpdate>(patch)
            .await
    }

    /// Triggers Computer Use immediate emergency stop (`computerUse.emergencyStop`)
    /// over the high-priority control lane so it is never queued behind active turns.
    pub async fn computer_use_emergency_stop(
        &self,
    ) -> Result<peer_contract::responses::EmergencyStopped, LocalCoreError> {
        self.call_control::<peer_contract::registry::ComputerUseEmergencyStop>(
            &peer_contract::params::ComputerUseEmergencyStopParams { version: Some(1) },
        )
        .await
    }

    /// Reads ADR 155 mobile remote access status (`remoteAccess.status`).
    pub async fn remote_access_status(
        &self,
    ) -> Result<peer_contract::responses::RemoteStatus, LocalCoreError> {
        self.call::<peer_contract::registry::RemoteAccessStatus>(&peer_contract::wire::Empty {})
            .await
    }

    /// Lists ADR 155 paired mobile devices (`remoteAccess.listDevices`).
    pub async fn remote_access_list_devices(
        &self,
    ) -> Result<peer_contract::responses::DeviceList, LocalCoreError> {
        self.call::<peer_contract::registry::RemoteAccessListDevices>(
            &peer_contract::wire::Empty {},
        )
        .await
    }

    /// Updates ADR 155 remote access configuration (`remoteAccess.setConfig`).
    pub async fn remote_access_set_config(
        &self,
        patch: Value,
    ) -> Result<peer_contract::responses::RemoteStatus, LocalCoreError> {
        self.checked_request::<peer_contract::registry::RemoteAccessSetConfig>(patch)
            .await
    }

    /// Creates a new ADR 155 mobile pairing QR session (`remoteAccess.createPairing`).
    pub async fn remote_access_create_pairing(
        &self,
    ) -> Result<peer_contract::responses::PairingOffer, LocalCoreError> {
        self.call::<peer_contract::registry::RemoteAccessCreatePairing>(
            &peer_contract::wire::Empty {},
        )
        .await
    }

    /// Revokes a paired ADR 155 mobile device (`remoteAccess.revokeDevice`).
    pub async fn remote_access_revoke_device(
        &self,
        device_id: &str,
    ) -> Result<peer_contract::responses::DeviceRevoked, LocalCoreError> {
        self.call::<peer_contract::registry::RemoteAccessRevokeDevice>(
            &peer_contract::params::RemoteAccessRevokeDeviceParams {
                device_id: Some(device_id.to_owned()),
            },
        )
        .await
    }

    /// Updates a Bot profile (display name, description, avatar parts, runtime) (`project.profile.update`).
    pub async fn update_bot_profile(
        &self,
        patch: Value,
    ) -> Result<peer_contract::responses::ProfileUpdated, LocalCoreError> {
        self.checked_request::<peer_contract::registry::ProjectProfileUpdate>(patch)
            .await
    }

    /// Creates a folder-bound project Bot (`project.bot.create` with `kind: "folder"`).
    pub async fn create_folder_bot(
        &self,
        display_name: &str,
        folder_path: &str,
    ) -> Result<BotMutationResponse, LocalCoreError> {
        self.create_folder_bot_opts(display_name, folder_path, None)
            .await
    }

    /// Creates a folder-bound project Bot with explicit `startFamiliarize` control (Item #758).
    pub async fn create_folder_bot_opts(
        &self,
        display_name: &str,
        folder_path: &str,
        start_familiarize: Option<bool>,
    ) -> Result<BotMutationResponse, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectBotCreate>(&peer_contract::wire::CreateBot {
            kind: "folder".into(),
            display_name: display_name.into(),
            folder_path: Some(folder_path.into()),
            start_familiarize,
        })
        .await
    }

    /// Probes the local loopback Ollama server (`classic.llm.local.probe`, Item #758).
    pub async fn probe_local_ollama(
        &self,
    ) -> Result<peer_contract::responses::LocalOllamaProbe, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicLlmLocalProbe>(&peer_contract::wire::Empty {})
            .await
    }

    /// Runs explicit read-only local project discovery (`workspace.discover_local_projects`, Item #758).
    pub async fn discover_local_projects(
        &self,
        limit: Option<u32>,
    ) -> Result<peer_contract::responses::WorkspaceDiscoveryResult, LocalCoreError> {
        self.call::<peer_contract::registry::WorkspaceDiscoverLocalProjects>(
            &peer_contract::params::WorkspaceDiscoverParams { limit },
        )
        .await
    }

    /// Lists Bot memories (`project.memory.list`).
    pub async fn project_memory_list(
        &self,
        workspace_id: &str,
    ) -> Result<peer_contract::responses::MemoryList, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectMemoryList>(
            &peer_contract::params::ProjectMemoryListParams {
                workspace_id: Some(workspace_id.to_owned()),
            },
        )
        .await
    }

    /// Updates Bot global/project memory switches (`project.memory.setSwitches`).
    pub async fn project_memory_set_switches(
        &self,
        workspace_id: &str,
        global_enabled: bool,
        project_enabled: bool,
        memory: &BotMemoryState,
    ) -> Result<peer_contract::responses::MemorySwitches, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectMemorySetSwitches>(
            &peer_contract::params::ProjectMemorySetSwitchesParams {
                workspace_id: Some(workspace_id.to_owned()),
                global_enabled: None,
                project_enabled: None,
                patch: Some(peer_contract::params::MemorySwitchesPatch {
                    global_enabled: Some(global_enabled),
                    project_enabled: Some(project_enabled),
                    auto_curate: None,
                    learn_preferences: None,
                }),
                expected: Some(peer_contract::params::MemoryExpectedRevisions {
                    settings_revision: Some(memory.settings_revision.clone()),
                    profile_revision: Some(memory.profile_revision.clone()),
                }),
            },
        )
        .await
    }

    /// Resolves a pending memory candidate suggestion (`memory.candidates.resolve`).
    pub async fn memory_candidate_resolve(
        &self,
        workspace_id: &str,
        candidate_id: &str,
        expected_revision: u64,
        action: &str,
    ) -> Result<peer_contract::responses::MemoryResolution, LocalCoreError> {
        self.call::<peer_contract::registry::MemoryCandidatesResolve>(
            &peer_contract::params::MemoryCandidatesResolveParams {
                workspace_id: Some(workspace_id.to_owned()),
                candidate_id: Some(candidate_id.to_owned()),
                expected_revision: Some(expected_revision),
                action: Some(action.to_owned()),
            },
        )
        .await
    }

    /// Cross-corpus Bot/Matter/Message/Memory search (`project.bot.search`).
    pub async fn project_bot_search(
        &self,
        workspace_id: &str,
        query: &str,
    ) -> Result<peer_contract::responses::BotSearch, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectBotSearch>(
            &peer_contract::params::ProjectBotSearchParams {
                workspace_id: Some(workspace_id.to_owned()),
                query: Some(query.to_owned()),
            },
        )
        .await
    }

    pub async fn proposal_metadata(
        &self,
    ) -> Result<Vec<peer_contract::responses::ConversationMeta>, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicConversationsList>(
            &peer_contract::params::ClassicConversationsListParams {
                include_message_count: Some(false),
            },
        )
        .await
    }
    pub async fn act_on_proposal(
        &self,
        proposal: &AutomationProposalItem,
        approve: bool,
    ) -> Result<peer_contract::responses::ProposalAction, LocalCoreError> {
        self.call::<peer_contract::registry::RoutineProposalAct>(
            &peer_contract::params::RoutineProposalActParams {
                conversation_id: proposal.conversation_id.clone(),
                proposal_id: proposal.proposal_id.clone(),
                fingerprint: proposal.fingerprint.clone(),
                action: if approve { "confirm" } else { "cancel" }.into(),
            },
        )
        .await
    }
    pub async fn toggle_routine(
        &self,
        id: &str,
        revision: u64,
        enabled: bool,
        operation: &str,
    ) -> Result<peer_contract::responses::RoutineMutation, LocalCoreError> {
        self.call::<peer_contract::registry::RoutineToggle>(
            &peer_contract::params::RoutineToggleParams {
                operation_id: Some(operation.to_owned()),
                routine_id: Some(id.to_owned()),
                expected_revision: Some(revision),
                enabled: Some(enabled),
            },
        )
        .await
    }
    pub async fn register_server(
        &self,
        record: &McpServerRecord,
    ) -> Result<peer_contract::responses::McpConnection, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicMcpConnectAndRegister>(
            &peer_contract::params::ClassicMcpConnectAndRegisterParams {
                server_url: Some(record.endpoint_or_command.to_owned()),
                server_name: Some(record.name.to_owned()),
            },
        )
        .await
    }
    pub async fn finish_mcp_login(
        &self,
        server: &str,
        code: &str,
    ) -> Result<peer_contract::responses::McpFinish, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicMcpOauthFinish>(
            &peer_contract::params::ClassicMcpOauthFinishParams {
                server_id: Some(server.to_owned()),
                authorization_code: Some(code.to_owned()),
            },
        )
        .await
    }
    /// Lists routines & read-only watches (`routine.list`).
    pub async fn routines_list(
        &self,
    ) -> Result<peer_contract::responses::RoutinePage, LocalCoreError> {
        self.call::<peer_contract::registry::RoutineList>(&peer_contract::wire::Empty {})
            .await
    }

    /// Reads routine scheduler runtime state (`routine.runtime_state`).
    pub async fn routines_runtime_state(
        &self,
    ) -> Result<peer_contract::responses::RoutineState, LocalCoreError> {
        self.call::<peer_contract::registry::RoutineRuntimeState>(&peer_contract::wire::Empty {})
            .await
    }

    /// Creates a routine (`routine.create`).
    pub async fn routine_create(
        &self,
        payload: Value,
    ) -> Result<peer_contract::responses::RoutineMutation, LocalCoreError> {
        self.checked_request::<peer_contract::registry::RoutineCreate>(payload)
            .await
    }

    /// Deletes a routine (`routine.delete`).
    pub async fn routine_delete(
        &self,
        routine_id: &str,
        expected_revision: u64,
        operation_id: &str,
    ) -> Result<peer_contract::responses::RoutineMutation, LocalCoreError> {
        self.call::<peer_contract::registry::RoutineDelete>(
            &peer_contract::params::RoutineDeleteParams {
                confirmed: Some(true),
                routine_id: Some(routine_id.to_owned()),
                expected_revision: Some(expected_revision),
                operation_id: Some(operation_id.to_owned()),
            },
        )
        .await
    }

    /// Triggers an immediate routine run (`routine.run_now`).
    pub async fn routine_run_now(
        &self,
        routine_id: &str,
        expected_revision: u64,
        operation_id: &str,
    ) -> Result<peer_contract::responses::RoutineLaunch, LocalCoreError> {
        self.call::<peer_contract::registry::RoutineRunNow>(
            &peer_contract::params::RoutineRunNowParams {
                routine_id: Some(routine_id.to_owned()),
                expected_revision: Some(expected_revision),
                operation_id: Some(operation_id.to_owned()),
            },
        )
        .await
    }

    /// Pauses or resumes the routine scheduler (`routine.set_runtime_paused`).
    pub async fn routines_set_paused(
        &self,
        paused: bool,
    ) -> Result<peer_contract::responses::RoutineState, LocalCoreError> {
        self.call::<peer_contract::registry::RoutineSetRuntimePaused>(
            &peer_contract::params::RoutineSetRuntimePausedParams {
                paused: Some(paused),
            },
        )
        .await
    }

    /// Lists installed Skills (`classic.skills.list`).
    pub async fn skills_list(
        &self,
    ) -> Result<Vec<peer_contract::responses::InstalledSkill>, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicSkillsList>(
            &peer_contract::params::ClassicSkillsListParams::default(),
        )
        .await
    }

    /// Enables or disables an installed Skill (`classic.skills.enable` / `disable`).
    pub async fn skill_set_enabled(
        &self,
        skill_id: &str,
        workspace_path: Option<&str>,
        enabled: bool,
    ) -> Result<Vec<peer_contract::responses::InstalledSkill>, LocalCoreError> {
        if enabled {
            self.call::<peer_contract::registry::ClassicSkillsEnable>(
                &peer_contract::params::ClassicSkillsEnableParams {
                    skill_id: Some(skill_id.into()),
                    workspace_path: workspace_path.map(str::to_owned),
                },
            )
            .await
        } else {
            self.call::<peer_contract::registry::ClassicSkillsDisable>(
                &peer_contract::params::ClassicSkillsDisableParams {
                    skill_id: Some(skill_id.into()),
                    workspace_path: workspace_path.map(str::to_owned),
                },
            )
            .await
        }
    }

    /// Queries SkillHub market (`classic.skills.skillhub_query`).
    pub async fn skills_skillhub_query(
        &self,
        query: &str,
        page: u32,
    ) -> Result<peer_contract::responses::SkillPage, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicSkillsSkillhubQuery>(
            &peer_contract::params::ClassicSkillsSkillhubQueryParams {
                query: Some(query.to_owned()),
                page: Some(u64::from(page)),
            },
        )
        .await
    }

    /// Queries ADR 136 preserved Qoder Skill Market (`classic.skills.qoder_query`).
    pub async fn skills_qoder_query(
        &self,
        query: &str,
        page: u32,
    ) -> Result<peer_contract::responses::SkillPage, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicSkillsQoderQuery>(
            &peer_contract::params::ClassicSkillsQoderQueryParams {
                query: Some(query.to_owned()),
                page: Some(u64::from(page)),
            },
        )
        .await
    }

    /// Installs a Skill from SkillHub (`classic.skills.skillhub_install`).
    pub async fn skills_skillhub_install(
        &self,
        slug: &str,
        workspace_id: Option<&str>,
    ) -> Result<peer_contract::responses::SkillInstallation, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicSkillsSkillhubInstall>(
            &peer_contract::params::ClassicSkillsSkillhubInstallParams {
                slug: Some(slug.into()),
                workspace_id: workspace_id.filter(|w| !w.is_empty()).map(str::to_owned),
            },
        )
        .await
    }

    /// Installs a Skill from ADR 136 Qoder Market (`classic.skills.qoder_install`).
    pub async fn skills_qoder_install(
        &self,
        slug: &str,
        workspace_id: Option<&str>,
    ) -> Result<peer_contract::responses::SkillInstallation, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicSkillsQoderInstall>(
            &peer_contract::params::ClassicSkillsQoderInstallParams {
                slug: Some(slug.into()),
                workspace_id: workspace_id.filter(|w| !w.is_empty()).map(str::to_owned),
            },
        )
        .await
    }

    /// Lists installed MCP servers (`classic.mcp.listInstalled`).
    pub async fn mcp_list_installed(
        &self,
    ) -> Result<peer_contract::responses::InstalledServers, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicMcpListInstalled>(
            &peer_contract::wire::Empty {},
        )
        .await
    }

    /// Lists projected MCP tool manifests (`classic.mcp.listCapabilities`).
    pub async fn mcp_list_capabilities(
        &self,
    ) -> Result<Vec<peer_contract::responses::McpCapability>, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicMcpListCapabilities>(
            &peer_contract::wire::Empty {},
        )
        .await
    }

    /// Enables or disables an MCP server (`classic.mcp.setEnabled`).
    pub async fn mcp_set_enabled(
        &self,
        server_id: &str,
        enabled: bool,
    ) -> Result<peer_contract::responses::McpServer, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicMcpSetEnabled>(
            &peer_contract::params::ClassicMcpSetEnabledParams {
                server_id: Some(server_id.to_owned()),
                enabled: Some(enabled),
            },
        )
        .await
    }

    /// Refreshes an MCP server manifest (`classic.mcp.refreshManifest`).
    pub async fn mcp_refresh_manifest(
        &self,
        server_id: &str,
    ) -> Result<peer_contract::responses::McpConnection, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicMcpRefreshManifest>(
            &peer_contract::params::ClassicMcpRefreshManifestParams {
                server_id: Some(server_id.to_owned()),
            },
        )
        .await
    }

    /// Starts OAuth authorization for an MCP server (`classic.mcp.oauthStart`).
    pub async fn mcp_oauth_start(
        &self,
        server_id: &str,
    ) -> Result<peer_contract::events::OAuthEvent, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicMcpOauthStart>(
            &peer_contract::params::ClassicMcpOauthStartParams {
                server_id: Some(server_id.to_owned()),
            },
        )
        .await
    }

    /// Cancels an in-flight MCP OAuth session (`classic.mcp.oauthCancel`).
    pub async fn mcp_oauth_cancel(
        &self,
        session_id: Option<&str>,
    ) -> Result<peer_contract::responses::OAuthCancelResult, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicMcpOauthCancel>(
            &peer_contract::params::ClassicMcpOauthCancelParams {
                session_id: session_id.map(str::to_owned),
            },
        )
        .await
    }

    /// Installation requires shutdown of the shared daemon even if more clients are attached.
    /// LocalCoreClient also returns Ok after a best-effort wait, so reject a surviving descriptor.
    pub async fn shutdown_daemon(&self) -> Result<(), LocalCoreError> {
        if self.inner.daemon_descriptor().is_some() && self.daemon_home.is_none() {
            return Err(LocalCoreError::Protocol {
                message: "No verified daemon home for shutdown".into(),
            });
        }
        self.inner.shutdown_daemon().await?;
        if let Some(home) = &self.daemon_home
            && !matches!(
                peer_core_rpc::daemon::read_daemon_descriptor(home),
                Ok(None)
            )
        {
            return Err(LocalCoreError::Protocol {
                message: "Could not confirm daemon shutdown".into(),
            });
        }
        Ok(())
    }

    /// Gracefully shuts down the client (and isolated daemon if `shutdown_if_last`).
    pub async fn shutdown(&self, shutdown_if_last: bool) -> Result<(), LocalCoreError> {
        self.inner.shutdown(shutdown_if_last).await
    }

    pub async fn shutdown_if_idle(&self) -> Result<(), LocalCoreError> {
        self.inner.shutdown_if_idle().await
    }

    pub async fn activate_bot_host(&self) -> Result<(), LocalCoreError> {
        let status = self
            .call::<peer_contract::registry::ProjectBotHostConfigure>(
                &peer_contract::responses::BotHostConfigureParams {
                    enabled: true,
                    proactivity: None,
                    concurrency: None,
                    heartbeat_interval_ms: None,
                    interactive_results: None,
                },
            )
            .await?;
        if status.enabled && status.ok != Some(false) {
            Ok(())
        } else {
            let message = [status.error_code, status.code, status.message, status.error]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ");
            Err(LocalCoreError::Protocol {
                message: if message.is_empty() {
                    "Bot host inactive".into()
                } else {
                    message
                },
            })
        }
    }

    pub async fn project_folder(&self, id: &str) -> Result<String, LocalCoreError> {
        let detail = self
            .call::<peer_contract::registry::ProjectBotGet>(&peer_contract::wire::Workspace {
                workspace_id: id.to_owned(),
            })
            .await?;
        detail
            .path
            .filter(|p| {
                !p.is_empty()
                    && detail.ok
                    && detail.item.as_ref().is_some_and(|i| i.workspace_id == id)
            })
            .ok_or_else(|| LocalCoreError::Protocol {
                message: "Project folder unavailable".into(),
            })
    }

    pub async fn roster_with_paths(
        &self,
        prior: &[BotListItem],
        changed: Option<&str>,
    ) -> Result<Vec<BotListItem>, LocalCoreError> {
        let mut items = self.list_bots().await?.items;
        for item in &mut items {
            if changed == Some(item.workspace_id.as_str()) && !item.is_global() {
                item.path = self.project_folder(&item.workspace_id).await?;
            } else if item.path.is_empty()
                && let Some(old) = prior.iter().find(|b| b.workspace_id == item.workspace_id)
            {
                item.path.clone_from(&old.path);
            }
        }
        Ok(items)
    }

    pub(crate) async fn initial_roster(&self) -> Result<BootstrapSnapshot, LocalCoreError> {
        self.read_roster(true).await
    }

    pub async fn ingest_attachment_path(
        &self,
        ws: &str,
        path: &str,
        id: Option<&str>,
        name: Option<&str>,
        mime_type: Option<&str>,
    ) -> Result<ComposerAttachmentPayload, String> {
        let resp = self
            .call::<peer_contract::registry::AttachmentsIngestPath>(
                &peer_contract::responses::IngestAttachmentParams {
                    workspace_id: ws.to_owned(),
                    path: path.to_owned(),
                    id: id.filter(|s| !s.trim().is_empty()).map(str::to_owned),
                    name: name.filter(|s| !s.trim().is_empty()).map(str::to_owned),
                    mime_type: mime_type
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_owned),
                },
            )
            .await
            .map_err(|e| e.to_string())?;
        if !resp.ok {
            return Err(resp
                .error
                .or(resp.code)
                .unwrap_or_else(|| "INGEST_FAILED".into()));
        }
        resp.attachment
            .ok_or_else(|| "INGEST_EMPTY_ATTACHMENT".into())
    }

    pub(crate) async fn ingest_selected_image(
        &self,
        ws: &str,
        path: &str,
    ) -> Option<(String, String)> {
        let att = self
            .ingest_attachment_path(ws, path, None, None, None)
            .await
            .ok()?;
        if att.kind != AttachmentKind::Image {
            return None;
        }
        Some((att.blob_digest?, att.mime_type))
    }

    pub async fn read_input_image(
        &self,
        workspace_id: &str,
        digest: &str,
        mime: &str,
    ) -> Option<String> {
        let resp = self
            .call::<peer_contract::registry::ProjectBotReadInputImage>(
                &peer_contract::responses::ReadInputImageParams {
                    workspace_id: workspace_id.to_owned(),
                    blob_digest: digest.to_owned(),
                    mime_type: mime.to_owned(),
                },
            )
            .await
            .ok()?;
        resp.ok
            .then_some(resp.data_url)
            .flatten()
            .filter(|v| v.starts_with("data:image/"))
    }

    pub async fn retry_delivery(
        &self,
        workspace_id: &str,
    ) -> Result<peer_contract::responses::BotRetried, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectBotRetry>(
            &peer_contract::params::ProjectBotRetryParams {
                workspace_id: Some(workspace_id.to_owned()),
                turn_id: None,
                delivery: Some(true),
            },
        )
        .await
    }

    pub async fn new_group_conversation(
        &self,
        id: &str,
        op: &str,
    ) -> Result<GroupMutationResponse, LocalCoreError> {
        self.call::<peer_contract::registry::GroupChatNewConversation>(
            &peer_contract::GroupBoundary {
                group_chat_id: id.to_owned(),
                operation_id: op.to_owned(),
                expected_revision: peer_contract::ExpectedRevision::Omitted,
            },
        )
        .await
    }

    pub(crate) async fn decision_detail(
        &self,
        req: &MatterGetRequest,
    ) -> Result<Option<MatterDetailSnapshot>, LocalCoreError> {
        self.matter_get(req).await
    }

    pub(crate) async fn older_activity(
        &self,
        ws: &str,
        id: &str,
        cursor: &str,
        revision: u64,
    ) -> Result<(Vec<MatterCollaborationEvent>, Option<String>), LocalCoreError> {
        let params = Versioned::new(MatterQuery {
            workspace_id: ws.to_owned(),
            matter_id: id.to_owned(),
            page: DetailPage {
                after_seq: None,
                activity_limit: 50,
                run_limit: 1,
                activity_cursor: Some(cursor.to_owned()),
            },
        });
        let raw = self
            .call::<peer_contract::registry::ProjectMatterGet>(&params)
            .await?;
        let detail = decode_matter_detail(ws, raw).ok_or_else(|| LocalCoreError::Protocol {
            message: "stale activity cursor".into(),
        })?;
        if detail.revision != revision || detail.activity_cursor.as_deref() == Some(cursor) {
            return Err(LocalCoreError::Protocol {
                message: "stale activity cursor".into(),
            });
        }
        Ok((detail.activities, detail.activity_cursor))
    }

    pub async fn fenced_checkouts(
        &self,
        ws: &str,
    ) -> Result<peer_contract::responses::FencedCheckoutsResult, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectWorktreeListFencedCleanupCandidates>(
            &peer_contract::wire::Workspace {
                workspace_id: ws.to_owned(),
            },
        )
        .await
    }

    pub async fn owner_remove_checkout(
        &self,
        ws: &str,
        id: &str,
        action: crate::state::CheckoutAction,
    ) -> Result<peer_contract::responses::OwnerCheckoutResult, LocalCoreError> {
        let (remove_directory, allow_dirty) = match action {
            crate::state::CheckoutAction::RemoveDirectory { allow_dirty } => (true, allow_dirty),
            crate::state::CheckoutAction::ClearRecord => (false, false),
        };
        self.call::<peer_contract::registry::ProjectWorktreeOwnerClearFenceAndRemove>(
            &peer_contract::responses::OwnerRemoveCheckoutParams {
                workspace_id: ws.to_owned(),
                worktree_id: id.to_owned(),
                owner_confirmed_no_live_process: true,
                allow_dirty,
                remove_directory,
            },
        )
        .await
    }

    pub async fn review_worker_exit(
        &self,
        workspace: &str,
        session: &str,
    ) -> Result<peer_contract::responses::ClaimClosureResult, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectBotRequestClaimClosure>(
            &peer_contract::responses::RequestClaimClosureParams {
                workspace_id: workspace.to_owned(),
                session_id: session.to_owned(),
                claim_id: None,
            },
        )
        .await
    }

    pub(crate) async fn usage_snapshot_refresh(
        &self,
        force: bool,
    ) -> Result<peer_contract::wire::UsageSnapshot, LocalCoreError> {
        self.call::<peer_contract::registry::ReadUsageSnapshot>(
            &peer_contract::params::UsageSnapshotQueryParams {
                force_refresh: Some(force),
                ..Default::default()
            },
        )
        .await
    }

    pub async fn usage_activity(
        &self,
        query: &usage::activity::ActivityQuery,
    ) -> Result<peer_contract::wire::UsageSnapshot, LocalCoreError> {
        self.call::<peer_contract::registry::ReadUsageSnapshot>(&query.params())
            .await
    }

    pub async fn usage_official(
        &self,
        group: Option<&str>,
        force: bool,
    ) -> Result<peer_contract::wire::UsageSnapshot, LocalCoreError> {
        self.call::<peer_contract::registry::ReadUsageSnapshot>(
            &peer_contract::params::UsageSnapshotQueryParams {
                window: Some("30d".into()),
                filters: Some(peer_contract::params::UsageActivityFiltersParams {
                    group_id: group.map(str::to_owned),
                    limit: 1,
                    ..Default::default()
                }),
                include_local_ledger: Some(false),
                refresh_subscription: Some(group.is_some()),
                refresh_vendor: Some(group.is_some()),
                refresh_runtime: Some(group.is_none()),
                force_refresh: Some(force),
                ..Default::default()
            },
        )
        .await
    }

    pub(crate) async fn usage_stats_refresh(
        &self,
        force: bool,
    ) -> Result<peer_contract::wire::UsageStats, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicUsageStats>(
            &peer_contract::params::ClassicUsageStatsParams {
                force_refresh: Some(force),
            },
        )
        .await
    }

    pub(crate) async fn usage_daily_refresh(
        &self,
        range: &str,
        force: bool,
    ) -> Result<peer_contract::wire::DailyUsage, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicUsageDaily>(
            &peer_contract::params::ClassicUsageDailyParams {
                range: Some(range.to_owned()),
                force_refresh: force.then_some(true),
            },
        )
        .await
    }

    pub async fn bot_memory(&self, workspace_id: &str) -> Result<BotMemoryState, LocalCoreError> {
        let ws_req = peer_contract::wire::Workspace {
            workspace_id: workspace_id.to_owned(),
        };
        let (list, cands) = tokio::try_join!(
            self.project_memory_list(workspace_id),
            self.call::<peer_contract::registry::MemoryCandidatesList>(&ws_req),
        )?;
        if !list.ok {
            return Err(LocalCoreError::Protocol {
                message: "Invalid memory response".into(),
            });
        }
        let policy = list.policy.as_ref();
        let items = list
            .items
            .unwrap_or_default()
            .into_iter()
            .map(|m| BotMemoryEntry {
                id: m.id.or(m.memory_id).unwrap_or_default(),
                source_file: m.topic.or(m.scope).unwrap_or_default(),
                title: m.kind.unwrap_or_default(),
                excerpt: m.summary.or(m.content).or(m.text).unwrap_or_default(),
                pinned: m.pinned.unwrap_or(false),
                updated_at: m.updated_at.unwrap_or_default(),
            })
            .collect();
        let candidates = cands
            .items
            .or(cands.candidates)
            .unwrap_or_default()
            .into_iter()
            .map(|c| BotMemoryCandidate {
                revision: c.revision.unwrap_or_default(),
                candidate_id: c.candidate_id.or(c.id).unwrap_or_default(),
                topic: c.topic.or(c.action).unwrap_or_default(),
                summary: c.summary.or(c.text).unwrap_or_default(),
                confidence_label: c.confidence_label.or(c.confidence).unwrap_or_default(),
            })
            .collect();
        Ok(BotMemoryState {
            settings_revision: policy
                .and_then(|p| p.settings_revision.clone())
                .unwrap_or_default(),
            profile_revision: policy
                .and_then(|p| p.profile_revision.clone())
                .unwrap_or_default(),
            global_memory_enabled: policy.and_then(|p| p.global_enabled).unwrap_or(true),
            project_memory_enabled: policy.and_then(|p| p.project_enabled).unwrap_or(true),
            items,
            candidates,
        })
    }

    pub async fn uninstall_skill(
        &self,
        id: &str,
        path: Option<&str>,
    ) -> Result<peer_contract::responses::UninstallSkillResult, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicSkillsUninstall>(
            &peer_contract::responses::UninstallSkillParams {
                skill_id: id.to_owned(),
                workspace_path: path.map(str::to_owned),
                active_workspace: None,
            },
        )
        .await
    }

    pub async fn uninstall_server(
        &self,
        id: &str,
    ) -> Result<peer_contract::responses::UninstallMcpResult, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicMcpUninstall>(
            &peer_contract::responses::UninstallMcpParams {
                server_id: id.to_owned(),
            },
        )
        .await
    }

    pub async fn rebind_folder(
        &self,
        ws: &str,
        path: &str,
    ) -> Result<peer_contract::responses::RebindFolderResult, LocalCoreError> {
        self.call::<peer_contract::registry::ProjectBotRebindFolder>(
            &peer_contract::responses::RebindFolderParams {
                workspace_id: ws.to_owned(),
                workspace_path: path.to_owned(),
            },
        )
        .await
    }

    pub async fn domain_skills(
        &self,
        paths: &[String],
    ) -> Result<Vec<peer_contract::responses::InstalledSkill>, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicSkillsList>(
            &peer_contract::params::ClassicSkillsListParams {
                workspace_paths: Some(paths.to_vec()),
            },
        )
        .await
    }

    pub async fn upload_skill(
        &self,
        b64: String,
        path: Option<String>,
    ) -> Result<peer_contract::responses::SkillInstallation, LocalCoreError> {
        self.call::<peer_contract::registry::ClassicSkillsUploadZip>(
            &peer_contract::responses::UploadSkillZipParams {
                zip_base64: b64,
                scope: if path.is_some() {
                    "workspace"
                } else {
                    "global"
                }
                .to_owned(),
                workspace_path: path,
            },
        )
        .await
    }

    pub async fn runs(
        &self,
        id: &str,
    ) -> Result<peer_contract::responses::RoutineRunsResult, LocalCoreError> {
        self.call::<peer_contract::registry::RoutineRuns>(
            &peer_contract::responses::RoutineRunsParams {
                routine_id: id.to_owned(),
                limit: Some(10),
            },
        )
        .await
    }

    // Dynamic patches still originate in state reducers. Reject a partial decode before
    // dispatch: losing nulls, unknown fields or a revision would change the operation.
    async fn checked_request<E: peer_contract::RpcEndpoint>(
        &self,
        patch: Value,
    ) -> Result<E::Response, LocalCoreError> {
        let invalid = || LocalCoreError::Protocol {
            message: format!(
                "{} request does not match the registered contract",
                E::METHOD
            ),
        };
        let request: E::Request = serde_json::from_value(patch.clone()).map_err(|_| invalid())?;
        if serde_json::to_value(&request).map_err(|_| invalid())? != patch {
            return Err(invalid());
        }
        self.call::<E>(&request).await
    }
    /// Decode once at the transport boundary, including control responses.
    pub async fn call<E: peer_contract::RpcEndpoint>(
        &self,
        req: &E::Request,
    ) -> Result<E::Response, LocalCoreError> {
        let params = serde_json::to_value(req).map_err(|err| LocalCoreError::Protocol {
            message: format!("{} request: {err}", E::METHOD),
        })?;
        #[cfg(test)]
        let full = params.get("afterSeq").is_none();
        let value = self
            .inner
            .request(E::METHOD, params)
            .await
            .inspect_err(|err| match err {
                LocalCoreError::Rpc(e) => {
                    eprintln!("RPC_FAILURE method={} code={}", E::METHOD, e.code)
                }
                LocalCoreError::Protocol { .. } => {
                    eprintln!("RPC_FAILURE method={} reason=invalid_frame", E::METHOD)
                }
                _ => {}
            })?;
        #[cfg(test)]
        if matches!(
            E::METHOD,
            peer_contract::registry::PROJECT_BOT_READ_PROJECTION_V1
                | peer_contract::registry::PROJECT_BOT_READ_CONVERSATION
        ) {
            let rows = ["messages", "items", "attempts", "actions", "rail"]
                .iter()
                .filter_map(|key| value[*key].as_array())
                .map(Vec::len)
                .sum();
            self.reads.lock().unwrap().push((
                E::METHOD.into(),
                full,
                rows,
                value.to_string().len(),
            ));
        }
        decode::response::<E>(value)
    }
}

/// Builds the honest NSH reverse `host.*` handler:
/// registers `host.ping`, `host.openExternal`, and `host.notification.show`,
/// and advertises ZERO unconfigured external capabilities.
pub fn build_nsh_reverse_host_handler<F, N>(
    open_external: F,
    on_notification: N,
) -> DefaultReverseHostHandler
where
    F: Fn(String) -> Result<(), RpcError> + Send + Sync + 'static,
    N: Fn(HostNotificationEvent) + Send + Sync + 'static,
{
    let open_fn = Arc::new(open_external);
    let notify_fn = Arc::new(on_notification);
    DefaultReverseHostHandler::new()
        .with_surface(NSH_HOST_SURFACE)
        .with_open_external(move |url| {
            let f = Arc::clone(&open_fn);
            async move { f(url) }
        })
        .with_notification_show(move |event| {
            let f = Arc::clone(&notify_fn);
            async move {
                f(event);
                Ok(())
            }
        })
}

/// Resolves the isolated `LocalCoreClientConfig` for the NSH desktop shell from
/// environment variables (`PEER_AGENT_HOME` / `PEER_DATA_HOME`, `PEER_CORE_BINARY_PATH`,
/// `PEER_NSH_TRANSPORT`). Never hardcodes user home paths.
pub fn build_client_config(
    data_home: PathBuf,
    host_handler: DefaultReverseHostHandler,
) -> LocalCoreClientConfig {
    let transport = match std::env::var("PEER_NSH_TRANSPORT")
        .ok()
        .as_deref()
        .map(str::trim)
    {
        Some("stdio") => TransportMode::Stdio,
        _ => TransportMode::Daemon,
    };

    let mut cfg = LocalCoreClientConfig::new(data_home)
        .with_transport(transport)
        // Canonical desktop client identity recognized by `peer-core-rpc` for local-host
        // desktop capabilities (`computerUse.*`, `remoteAccess.*`), while the reverse host
        // surface continues identifying itself as `NSH_HOST_SURFACE` ("peer-desktop-nsh").
        .with_client_info("peer-desktop", env!("CARGO_PKG_VERSION"))
        .with_reverse_host(host_handler);

    // Signed handoff requires an explicit successor version, including
    // replacements with the same marketing version and a new CDHash.
    if matches!(cfg.transport, TransportMode::Daemon) {
        cfg = cfg.with_expected_version(env!("CARGO_PKG_VERSION"));
    }

    if let Ok(bin) = std::env::var("PEER_CORE_BINARY_PATH") {
        let trimmed = bin.trim();
        if !trimmed.is_empty() {
            cfg = cfg.with_binary_path(PathBuf::from(trimmed));
        }
    }

    cfg
}

/// Only return fixed labels, numeric RPC codes and schema identifiers.
/// LocalCoreError::Display can include request values and local paths.
pub(crate) fn diagnostic(method: &str, error: &LocalCoreError) -> String {
    let reason = match error {
        LocalCoreError::Rpc(e) => format!("RPC {}", e.code),
        LocalCoreError::Timeout { .. } => "TIMEOUT 等待本机服务超时".into(),
        LocalCoreError::Disconnected { .. } | LocalCoreError::Shutdown => {
            "DISCONNECTED 本机服务连接已断开".into()
        }
        LocalCoreError::Backpressure { .. } => "BACKPRESSURE 本机服务繁忙".into(),
        LocalCoreError::Cancelled => "CANCELLED 请求已取消".into(),
        LocalCoreError::Protocol { message } => {
            let field = ["untagged enum ", "missing field `", "unknown field `"]
                .iter()
                .find_map(|prefix| {
                    message.split_once(prefix).map(|(_, tail)| {
                        tail.chars()
                            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                            .take(64)
                            .collect::<String>()
                    })
                })
                .unwrap_or_default();
            format!("PROTOCOL_ERROR 响应结构不匹配 {field}")
        }
        _ => "LOCAL_CORE_ERROR 本机服务不可用".into(),
    };
    format!("{method} · {reason}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use peer_core_rpc::{CoreCapabilitiesSummary, InitializeResult, PROTOCOL_VERSION, ServerInfo};
    use tempfile::TempDir;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    async fn send_frame<W: AsyncWriteExt + Unpin>(writer: &mut W, payload: &Value) {
        let mut bytes = serde_json::to_vec(payload).expect("serialize");
        bytes.push(b'\n');
        writer.write_all(&bytes).await.expect("write");
        writer.flush().await.expect("flush");
    }

    #[tokio::test]
    async fn typed_rpc_facade_hydrates_bootstrap_projection_groups_and_avatar() {
        let tmp = TempDir::new().expect("tempdir");
        let (client_stream, server_stream) = tokio::io::duplex(64 * 1024);
        let (client_read, client_write) = tokio::io::split(client_stream);
        let (server_read, mut server_write) = tokio::io::split(server_stream);

        let server = tokio::spawn(async move {
            let mut reader = BufReader::new(server_read);
            let mut initial_roster = true;
            let mut line = String::new();
            loop {
                line.clear();
                let n = reader.read_line(&mut line).await.expect("read");
                if n == 0 {
                    break;
                }
                let msg: Value = serde_json::from_str(&line).expect("json");
                let id = msg["id"].clone();
                let method = msg["method"].as_str().unwrap_or("");
                if method == "project.bot.list" {
                    if initial_roster {
                        assert_eq!(msg["params"], json!({"initialRoster":true}));
                        initial_roster = false;
                    } else {
                        assert_eq!(msg["params"], json!({}));
                    }
                }
                let result = match method {
                    "core.initialize" => {
                        let init = InitializeResult {
                            bound_cdhash: None,
                            protocol_version: PROTOCOL_VERSION,
                            server: ServerInfo {
                                name: "peer-core".to_owned(),
                                version: "0.1.0-rc.55".to_owned(),
                            },
                            pid: 4242,
                            capabilities: CoreCapabilitiesSummary {
                                project_session_coordination_version: Some(1),
                                domains: vec!["core".to_owned(), "project".to_owned()],
                                planned_domains: vec![],
                                bidirectional_host_calls: true,
                                registered_external_capabilities: vec![],
                            },
                            memory_writer_guard: None,
                        };
                        serde_json::to_value(init).expect("init")
                    }
                    "core.ping" => json!({
                        "ok": true,
                        "hostProbe": { "ok": true, "surface": NSH_HOST_SURFACE }
                    }),
                    "remoteAccess.setConfig" => {
                        assert_eq!(
                            msg["params"],
                            json!({"expectedRevision":4,"enabled":false,"lanDiscoveryEnabled":false,"relayUrl":null})
                        );
                        json!({"ok":true,"enabled":false})
                    }
                    "settings.update" => {
                        assert_eq!(
                            msg["params"],
                            json!({"appearance":{"mode":"dark","glassOpacity":90}})
                        );
                        json!({"ok":true})
                    }
                    "settings.get" => json!({
                        "locale": "zh-CN",
                        "localAccessLevel": "ask_before_local",
                        "appearance": { "mode": "dark" }
                    }),
                    "project.bot.list" => json!({
                        "ok": true,
                        "items": [
                            {
                                "workspaceId": "__global__",
                                "botId": "__global__",
                                "logicalConversationId": "bot:__global__",
                                "profile": {
                                    "kind": "global",
                                    "displayName": "Peer",
                                    "avatar": {
                                        "kind": "generated",
                                        "shape": "star",
                                        "color": "#6474e5",
                                        "variant": 0,
                                        "head": "none",
                                        "neck": "moon"
                                    }
                                },
                                "state": { "needsYou": 0, "unread": 0, "running": 1 },
                                "preview": "全局统筹已就绪"
                            },
                            {
                                "workspaceId": "ws-alpha",
                                "botId": "bot-alpha",
                                "logicalConversationId": "conv-alpha",
                                "path": "/tmp/ws-alpha",
                                "profile": { "name": "Alpha Cat", "engine": "codex" },
                                "state": { "phase": "idle", "needsYou": false }
                            }
                        ]
                    }),
                    "group.chat.list" => json!({
                        "ok": true,
                        "items": [
                            {
                                "meta": {
                                    "id": "grp-release",
                                    "title": "发布联调群",
                                    "memberBotIds": ["__global__", "ws-alpha"],
                                    "archived": false,
                                    "revision": 3
                                },
                                "latestSeq": 12
                            }
                        ]
                    }),
                    "project.bot.globalPreferences.get" => json!({
                        "ok": true,
                        "visible": true,
                        "pinned": true,
                        "revision": "read-revision"
                    }),
                    "project.bot.globalPreferences.update" => {
                        assert_eq!(msg["params"]["expectedRevision"], "read-revision");
                        if msg["params"]["pinned"] == false {
                            json!({"ok":true,"visible":true,"pinned":false,"revision":"saved"})
                        } else {
                            json!({"ok":false,"code":"SETTINGS_CONFLICT"})
                        }
                    }
                    "project.profile.readAvatar" => json!({
                        "ok": true,
                        "dataUrl": "data:image/png;base64,AAAA"
                    }),
                    "workspace.list" => json!([
                        { "id": "ws-alpha", "path": "/tmp/ws-alpha", "name": "Alpha" }
                    ]),
                    "project.bot.readProjectionV1" => json!({
                        "schemaVersion": 1,
                        "logicalConversationId":"conv-alpha","generation":1,"snapshotSeq":1,"segmentNo":1,"sourceWatermarks":{},"attempts":[],"rail":[],"actions":[],"tombstones":[],"resetRequired":false,
                        "archivedTotal": 2,
                        "items": [
                            {
                                "matterId":"m-1","briefRevision":1,"version":1,"executionOutcome":null,
                                "verification":{"status":"pending","deliveryValidity":"missing","l1":"pending","l2":null,"reasonCodes":[]},
                                "finalization":{"status":"pending"},"timeline":{"status":"none"},"resourceAvailability":"available","actionIds":[],"semanticCode":"running",
                                "number": 1,
                                "display": { "zh": "校验 Frost v2 主题对比度", "en": "Verify Frost v2 contrast" },
                                "presentation": {
                                    "phase": "running",
                                    "tone": "active",
                                    "badgeLabel": { "zh": "执行中", "en": "Running" },
                                    "durationMs": 42000,"attentionFlags":[],"actions":[]
                                }
                            }
                        ]
                    }),
                    "classic.mcp.connectAndRegister" => {
                        assert_eq!(
                            msg["params"],
                            json!({"serverName":"Demo","serverUrl":"https://example.invalid/mcp"})
                        );
                        json!({"ok":true})
                    }
                    "classic.mcp.listInstalled" => json!({"servers":[{"id":"demo","name":"Demo"}]}),
                    "classic.mcp.oauthFinish" => {
                        assert_eq!(
                            msg["params"],
                            json!({"serverId":"demo","authorizationCode":"sample-code"})
                        );
                        json!({"ok":true})
                    }
                    "routine.proposal.act" => {
                        assert_eq!(
                            msg["params"],
                            json!({"conversationId":"c1","proposalId":"p1","fingerprint":"fp","action":"confirm"})
                        );
                        json!({"ok":false,"code":"DAEMON_REQUIRED"})
                    }
                    "classic.conversations.list" => json!([]),
                    "routine.list" => json!({"items":[]}),
                    "project.bot.stopResponse" => json!({ "ok": true, "stopped": true }),
                    "core.shutdown" => {
                        send_frame(
                            &mut server_write,
                            &json!({ "jsonrpc": "2.0", "id": id, "result": { "ok": true } }),
                        )
                        .await;
                        break;
                    }
                    _ => json!({ "ok": true }),
                };
                send_frame(
                    &mut server_write,
                    &json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                )
                .await;
            }
        });

        let handler = build_nsh_reverse_host_handler(|_| Ok(()), |_| {});
        assert!(
            handler.external_capabilities().is_empty(),
            "NSH host must not advertise unregistered external capabilities"
        );
        let cfg = LocalCoreClientConfig::new(tmp.path())
            .with_transport(TransportMode::Stdio)
            .with_heartbeat_interval(None)
            .with_reverse_host(handler);

        let rpc = PeerRpcClient::connect_io(client_read, client_write, cfg)
            .await
            .expect("connect_io");

        // Preserve explicit null, and refuse a destructive edit if any input
        // field would be omitted by the contract before dispatch.
        assert!(rpc.remote_access_set_config(json!({"expectedRevision":4,"enabled":false,"lanDiscoveryEnabled":false,"relayUrl":null})).await.unwrap().ok==Some(true));
        assert!(
            rpc.update_settings_patch(json!({"appearance":{"mode":"dark","glassOpacity":90}}))
                .await
                .unwrap()
                .ok
                == Some(true)
        );
        for patch in [json!({"unsupported":false}), json!({"locale":null})] {
            assert!(matches!(
                rpc.update_settings_patch(patch).await,
                Err(LocalCoreError::Protocol { .. })
            ));
        }
        let ping = rpc.ping(true).await.expect("ping");
        assert!(ping.ok);
        assert_eq!(
            ping.host_probe.and_then(|p| p.surface).as_deref(),
            Some(NSH_HOST_SURFACE)
        );

        let first = rpc.initial_roster().await.expect("initial roster");
        assert_eq!(first.bots.len(), 2);
        assert!(first.groups.is_empty());
        let snap = rpc.bootstrap().await.expect("bootstrap");
        assert_eq!(snap.server_version, "0.1.0-rc.55");
        assert_eq!(snap.daemon_pid, 4242);
        assert_eq!(snap.connection_generation, 1);
        assert_eq!(snap.settings.appearance.mode, SettingsAppearanceMode::Dark);
        assert_eq!(snap.settings.effective_locale(), "zh-CN");
        assert_eq!(snap.bots.len(), 2);
        assert!(snap.bots[0].is_global());
        assert_eq!(snap.bots[0].display_name(), "Peer");
        assert_eq!(snap.bots[1].display_name(), "Alpha Cat");
        assert_eq!(snap.groups.len(), 1);
        assert_eq!(snap.groups[0].display_title(), "发布联调群");
        assert!(snap.global_preferences.pinned);
        assert!(
            !rpc.update_global_preferences(None, Some(false))
                .await
                .unwrap()
                .pinned
        );
        assert_eq!(
            rpc.update_global_preferences(None, Some(true))
                .await
                .unwrap(),
            snap.global_preferences
        );
        assert_eq!(snap.workspaces.len(), 1);

        let avatar = rpc.read_avatar("ws-alpha").await.expect("read_avatar");
        assert!(avatar.ok);
        assert_eq!(
            avatar.data_url.as_deref(),
            Some("data:image/png;base64,AAAA")
        );

        let proj = rpc
            .read_projection_v1(&ReadProjectionRequest {
                after_seq: None,
                cursor: None,
                workspace_id: "ws-alpha".to_owned(),
                bot_id: "bot-alpha".to_owned(),
                logical_conversation_id: "conv-alpha".to_owned(),
                locale: "zh-CN".to_owned(),
                limit: 20,
            })
            .await
            .expect("projection");
        assert_eq!(u8::from(proj.schema_version.clone()), 1);
        assert_eq!(proj.items.len(), 1);
        assert_eq!(
            proj.items[0].authoritative_badge(crate::ui::i18n::Locale::ZhCn),
            "执行中"
        );
        assert_eq!(proj.archived_count(), 2);

        use crate::{
            state::{AppCommand, RuntimeBridge},
            state_wave4::handle_wave4_worker_command,
        };
        let bridge = RuntimeBridge::new_isolated();
        handle_wave4_worker_command(
            &rpc,
            &bridge,
            AppCommand::RegisterMcpServer(McpServerRecord {
                transport: "streamable_http".into(),
                endpoint_or_command: "https://example.invalid/mcp".into(),
                name: "Demo".into(),
                ..Default::default()
            }),
        )
        .await;
        assert_eq!(
            bridge.snapshot().capabilities.mcp_servers[0].server_id,
            "demo"
        );
        bridge.update_snapshot(|s|{
          s.oauth_session=Some(OAuthSessionState{domain:"mcp".into(),session_id:"s1".into(),provider_or_server_id:"demo".into(),flow:"manual".into(),authorization_url:String::new(),user_code:None,expires_at:None,status:OAuthSessionPhase::AwaitingAuthorization,message:None});
          s.automations.proposals=automations::active_proposals(&serde_json::from_value::<Vec<peer_contract::responses::ConversationMeta>>(json!([{"id":"c1","automationCreateContext":{"activeProposal":{"proposalId":"p1","conversationId":"c1","fingerprint":"fp","status":"proposed","definition":{"name":"Daily","prompt":"test","workspacePath":"/tmp","schedule":{"timezone":"UTC"}}}}}])).unwrap());
        });
        handle_wave4_worker_command(
            &rpc,
            &bridge,
            AppCommand::SubmitOAuthCode {
                session_id: "s1".into(),
                code: "sample-code".into(),
            },
        )
        .await;
        assert_eq!(
            bridge.snapshot().oauth_session.unwrap().status,
            OAuthSessionPhase::Completed
        );
        assert_eq!(bridge.snapshot().automations.proposals.len(), 1);
        handle_wave4_worker_command(
            &rpc,
            &bridge,
            AppCommand::DecideAutomationProposal {
                proposal_id: "p1".into(),
                approve: true,
            },
        )
        .await;
        assert!(bridge.snapshot().command_error.is_some());
        assert!(bridge.snapshot().automations.routines.is_empty());
        let stop = rpc.stop_response("ws-alpha").await.expect("stop");
        assert_eq!(stop.stopped, Some(true));

        rpc.shutdown(false).await.expect("shutdown");
        let _ = server.await;
    }
}

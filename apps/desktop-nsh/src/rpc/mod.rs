//! Strongly typed Wave 0–2 domain RPC facade directly over
//! [`peer_core_rpc::LocalCoreClient`] (zero hand-written JSON-RPC transport).

#![forbid(unsafe_code)]

pub mod automations;
pub mod capabilities;
pub mod conversation;
pub(crate) mod editor;
pub mod group;
pub mod matter;
pub mod runtime;
pub mod settings;
pub mod types;
pub mod usage;
pub mod workbench;
pub(crate) mod worker_conversation;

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
    DailyActivityPoint, QuotaChannelCard, QuotaHealth, QuotaWindowItem, UnifiedUsageState,
    UsageAttributionRow, UsageHeatmapCell, format_compact_tokens, merge_usage_snapshot,
    sort_quota_channels,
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

use peer_core_rpc::{
    BundleRebindOutcome, ConnectionState, DefaultReverseHostHandler, FilteredEventReceiver,
    HostNotificationEvent, LocalCoreClient, LocalCoreClientConfig, LocalCoreError, RpcError,
    TransportMode, is_priority_control_method,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};
use tokio::io::{AsyncRead, AsyncWrite};

/// Reverse host surface identifier declared by the pure-Rust NSH desktop shell.
pub const NSH_HOST_SURFACE: &str = "peer-desktop-nsh";

/// Strongly typed domain RPC client wrapping [`LocalCoreClient`].
#[derive(Clone, Debug)]
pub struct PeerRpcClient {
    inner: LocalCoreClient,
    daemon_home: Option<PathBuf>,
}

impl PeerRpcClient {
    /// Connects directly to `peer-native` using [`LocalCoreClient::connect`].
    pub async fn connect(config: LocalCoreClientConfig) -> Result<Self, LocalCoreError> {
        let daemon_home =
            matches!(config.transport, TransportMode::Daemon).then(|| config.data_home.clone());
        let inner = LocalCoreClient::connect(config).await?;
        Ok(Self { inner, daemon_home })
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
        })
    }

    /// Wraps an already-connected [`LocalCoreClient`].
    pub fn from_client(inner: LocalCoreClient) -> Self {
        Self {
            inner,
            daemon_home: None,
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
        self.call_typed("core.ping", json!({ "probeHost": probe_host }))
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

    /// Reads persisted settings (`settings.get`), preserving raw JSON for full Settings hydration.
    pub async fn get_settings(&self) -> Result<SettingsSnapshot, LocalCoreError> {
        let raw = self.read_domain("settings.get", json!({})).await?;
        Self::decode_settings(raw)
    }
    fn decode_settings(raw: Value) -> Result<SettingsSnapshot, LocalCoreError> {
        let mut snap: SettingsSnapshot =
            serde_path_to_error::deserialize(raw.clone()).map_err(|err| {
                tracing::warn!(method="settings.get",path=%err.path(),"invalid Core response");
                LocalCoreError::Protocol {
                    message: format!("invalid settings response at {}", err.path()),
                }
            })?;
        snap.raw_json = Some(raw);
        Ok(snap)
    }

    /// Reads raw persisted settings JSON (`settings.get`).
    pub async fn get_settings_raw(&self) -> Result<Value, LocalCoreError> {
        self.read_domain("settings.get", json!({})).await
    }

    /// Persists the selected Frost v2 appearance mode (`settings.update`).
    pub async fn update_appearance_mode(
        &self,
        mode: SettingsAppearanceMode,
    ) -> Result<SettingsSnapshot, LocalCoreError> {
        let appearance = self.appearance_patch(mode, None).await?;
        self.call_typed("settings.update", json!({ "appearance": appearance }))
            .await
    }

    // Core merges only top-level keys. Preserve other clients' appearance preferences.
    pub(crate) async fn appearance_patch(
        &self,
        mode: SettingsAppearanceMode,
        opacity: Option<u8>,
    ) -> Result<Value, LocalCoreError> {
        let raw = self.get_settings_raw().await?;
        let mut appearance = raw
            .get("appearance")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        appearance.insert("mode".into(), json!(mode));
        if let Some(opacity) = opacity {
            appearance.insert("glassOpacity".into(), json!(opacity.clamp(40, 100)));
        }
        Ok(Value::Object(appearance))
    }

    /// Desktop owns host activation. Core acquires leases and recovers queued work.
    pub async fn activate_bot_host(&self) -> Result<(), LocalCoreError> {
        let status = self
            .inner
            .request_with_timeout(
                "project.bot.hostConfigure",
                json!({"enabled":true}),
                Duration::from_secs(60),
            )
            .await?;
        if status["enabled"] == true && status["ok"] != false {
            Ok(())
        } else {
            let message = ["errorCode", "code", "message", "error"]
                .iter()
                .filter_map(|key| status[key].as_str())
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

    /// Lists all configured Project Agent Bots (`project.bot.list`).
    pub async fn list_bots(&self) -> Result<BotListResponse, LocalCoreError> {
        self.call_typed("project.bot.list", json!({})).await
    }

    /// The project registry also owns folders that are absent from workspace.list.
    pub async fn project_folder(&self, id: &str) -> Result<String, LocalCoreError> {
        let detail = self
            .inner
            .request("project.bot.get", json!({"workspaceId":id}))
            .await?;
        detail["path"]
            .as_str()
            .filter(|p| {
                !p.is_empty() && detail["ok"] == true && detail["item"]["workspaceId"] == id
            })
            .map(str::to_owned)
            .ok_or_else(|| LocalCoreError::Protocol {
                message: "Project folder unavailable".into(),
            })
    }

    /// A list delta has no path field. Retain other known paths without probing every bot on each event.
    pub async fn roster_with_paths(
        &self,
        prior: &[BotListItem],
        changed: Option<&str>,
    ) -> Result<Vec<BotListItem>, LocalCoreError> {
        let mut items = Self::resolve_roster(self.list_bots().await?, &[])?;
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

    fn resolve_roster(
        roster: BotListResponse,
        workspaces: &[WorkspaceSummary],
    ) -> Result<Vec<BotListItem>, LocalCoreError> {
        let ws_paths: HashMap<&str, &str> = workspaces
            .iter()
            .map(|w| (w.id.as_str(), w.path.as_str()))
            .collect();

        if !roster.ok {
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

        Ok(bots)
    }

    /// Ensures the global `Peer` Bot exists (`project.bot.ensureGlobal`).
    pub async fn ensure_global_bot(&self) -> Result<BotMutationResponse, LocalCoreError> {
        self.call_typed("project.bot.ensureGlobal", json!({})).await
    }

    /// Creates a managed Bot (`project.bot.create`).
    pub async fn create_managed_bot(
        &self,
        display_name: &str,
    ) -> Result<BotMutationResponse, LocalCoreError> {
        self.call_typed(
            "project.bot.create",
            json!({ "kind": "managed", "displayName": display_name }),
        )
        .await
    }

    /// Deletes a non-global Bot (`project.bot.delete`).
    pub async fn delete_bot(
        &self,
        workspace_id: &str,
    ) -> Result<BotMutationResponse, LocalCoreError> {
        self.call_typed("project.bot.delete", json!({ "workspaceId": workspace_id }))
            .await
    }

    /// Reads Global Bot visibility / pin preferences (`project.bot.globalPreferences.get`).
    pub async fn get_global_preferences(&self) -> Result<GlobalBotPreferences, LocalCoreError> {
        self.call_typed("project.bot.globalPreferences.get", json!({}))
            .await
    }

    /// Updates Global Bot visibility / pin preferences (`project.bot.globalPreferences.update`).
    pub async fn update_global_preferences(
        &self,
        visible: Option<bool>,
        pinned: Option<bool>,
    ) -> Result<GlobalBotPreferences, LocalCoreError> {
        let mut map = serde_json::Map::new();
        if let Some(v) = visible {
            map.insert("visible".to_owned(), Value::Bool(v));
        }
        if let Some(p) = pinned {
            map.insert("pinned".to_owned(), Value::Bool(p));
        }
        self.call_typed("project.bot.globalPreferences.update", Value::Object(map))
            .await
    }

    /// Lists multi-Bot group chats (`group.chat.list`), gracefully returning an
    /// empty list if the domain is empty or unavailable.
    pub async fn list_groups(&self) -> Result<GroupChatListResponse, LocalCoreError> {
        let mut result = GroupChatListResponse::default();
        let mut cursors = std::collections::HashSet::new();
        let mut restarted = false;
        loop {
            let mut request = json!({"archived":false,"limit":100});
            if let Some(cursor) = result.next_cursor.take() {
                request["cursor"] = json!(cursor);
            }
            let page: GroupChatListResponse = self.call_typed("group.chat.list", request).await?;
            if !page.ok {
                if !restarted && page.code.as_deref() == Some("STALE_CURSOR") {
                    restarted = true;
                    result.items.clear();
                    cursors.clear();
                    continue;
                }
                return Ok(page);
            }
            result
                .items
                .extend(page.items.into_iter().filter(|g| !g.meta.archived));
            let Some(cursor) = page.next_cursor else {
                result.ok = true;
                return Ok(result);
            };
            if !cursors.insert(cursor.clone()) {
                return Ok(GroupChatListResponse::default());
            }
            result.next_cursor = Some(cursor);
        }
    }

    /// Reads an uploaded custom Bot photo avatar (`project.profile.readAvatar`).
    pub async fn read_avatar(
        &self,
        workspace_id: &str,
    ) -> Result<ReadAvatarResponse, LocalCoreError> {
        self.call_typed(
            "project.profile.readAvatar",
            json!({ "workspaceId": workspace_id }),
        )
        .await
    }

    /// Reads the canonical v10 Bot projection (`project.bot.readProjectionV1`).
    pub async fn read_projection_v1(
        &self,
        req: &ReadProjectionRequest,
    ) -> Result<ProjectionSnapshot, LocalCoreError> {
        let params = serde_json::to_value(req).map_err(|err| LocalCoreError::Protocol {
            message: format!("failed serializing ReadProjectionRequest: {err}"),
        })?;
        self.call_typed("project.bot.readProjectionV1", params)
            .await
    }

    /// Foreground attempts are newest first. A blocking turn can precede the
    /// visible page. Continue through full Matter pages as well, without
    /// combining results across a reset or a new snapshot.
    pub(crate) async fn read_delivery_projection(
        &self,
        req: &ReadProjectionRequest,
    ) -> Result<ProjectionSnapshot, LocalCoreError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Page {
            next_cursor: Option<String>,
            #[serde(default)]
            reset_required: bool,
            #[serde(flatten)]
            snapshot: ProjectionSnapshot,
        }
        let mut params = serde_json::to_value(req).map_err(|e| LocalCoreError::Protocol {
            message: e.to_string(),
        })?;
        let method = "project.bot.readProjectionV1";
        let mut page: Page = self.call_typed(method, params.clone()).await?;
        if page.snapshot.items.len() == req.limit as usize
            || page
                .snapshot
                .attempts
                .iter()
                .any(|a| a["state"] == "queued")
            || page
                .snapshot
                .actions
                .iter()
                .any(|a| a["kind"] == "reconcile" && a["subject"]["attemptId"].is_string())
        {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            while let Some(cursor) = page.next_cursor.take() {
                params["cursor"] = json!(cursor);
                params["limit"] = json!(512);
                let Ok(Ok(next)) = tokio::time::timeout_at(
                    deadline,
                    self.call_typed::<Page>(method, params.clone()),
                )
                .await
                else {
                    break;
                };
                if next.reset_required
                    || next.snapshot.snapshot_seq != page.snapshot.snapshot_seq
                    || next.snapshot.generation != page.snapshot.generation
                    || next.snapshot.logical_conversation_id
                        != page.snapshot.logical_conversation_id
                {
                    break;
                }
                let full = next.snapshot.attempts.len() == 512 || next.snapshot.items.len() == 512;
                page.snapshot.items.extend(next.snapshot.items);
                page.snapshot.attempts.extend(next.snapshot.attempts);
                if !full || next.next_cursor.as_deref() == Some(&cursor) {
                    break;
                }
                page.next_cursor = next.next_cursor;
            }
        }
        Ok(page.snapshot)
    }

    /// Lists registered workspaces (`workspace.list`).
    pub async fn list_workspaces(&self) -> Result<Vec<WorkspaceSummary>, LocalCoreError> {
        let raw = self.inner.request("workspace.list", json!({})).await?;
        Self::decode_workspaces(raw)
    }
    fn decode_workspaces(raw: Value) -> Result<Vec<WorkspaceSummary>, LocalCoreError> {
        let array = if let Some(arr) = raw.as_array() {
            arr.clone()
        } else if let Some(arr) = raw.get("items").and_then(Value::as_array) {
            arr.clone()
        } else if let Some(arr) = raw.get("workspaces").and_then(Value::as_array) {
            arr.clone()
        } else {
            tracing::warn!(
                method = "workspace.list",
                path = "$",
                "invalid Core response"
            );
            return Err(LocalCoreError::Protocol {
                message: "invalid workspace list".into(),
            });
        };
        serde_path_to_error::deserialize(Value::Array(array)).map_err(|err| {
            tracing::warn!(method="workspace.list",path=%err.path(),"invalid Core response");
            LocalCoreError::Protocol {
                message: format!("invalid workspace list at {}", err.path()),
            }
        })
    }

    /// Sends a high-priority control-plane request (preempting queued normal bulk frames via
    /// `LocalCoreClient`'s priority control lane with a tight 5-second bound).
    pub async fn call_control(&self, method: &str, params: Value) -> Result<Value, LocalCoreError> {
        // `LocalCoreClient::request_with_timeout` routes `is_priority_control_method`
        // (`project.bot.stopResponse`, `project.bot.cancelSession`, `$/cancelRequest`,
        // `core.ping`, `core.shutdown`) onto `WritePriority::Control`.
        let _is_control_lane = is_priority_control_method(method);
        self.inner
            .request_with_timeout(method, params, Duration::from_secs(5))
            .await
    }

    /// Cancels an active Bot generation on the high-priority control write lane.
    pub async fn stop_response(&self, workspace_id: &str) -> Result<Value, LocalCoreError> {
        self.call_control(
            "project.bot.stopResponse",
            json!({ "workspaceId": workspace_id }),
        )
        .await
    }

    /// Cancels a specific active Bot turn on the high-priority control write lane.
    pub async fn stop_turn(
        &self,
        workspace_id: &str,
        turn_id: &str,
    ) -> Result<Value, LocalCoreError> {
        self.call_control(
            "project.bot.stopResponse",
            json!({ "workspaceId": workspace_id, "turnId": turn_id }),
        )
        .await
    }

    /// Cancels a delegated work session on the high-priority control write lane.
    pub async fn cancel_session(
        &self,
        workspace_id: &str,
        session_id: &str,
    ) -> Result<Value, LocalCoreError> {
        self.call_control(
            "project.bot.cancelSession",
            json!({ "workspaceId": workspace_id, "sessionId": session_id, "reason": "user_cancel" }),
        )
        .await
    }

    /// Reads paginated conversation messages & quiet orchestration feed (`project.bot.readConversation`).
    pub async fn read_conversation(
        &self,
        req: &ReadConversationRequest,
    ) -> Result<ReadConversationResponse, LocalCoreError> {
        let mut params = serde_json::to_value(req).map_err(|err| LocalCoreError::Protocol {
            message: format!("failed serializing ReadConversationRequest: {err}"),
        })?;
        params["latest"] = json!(true);
        let raw = self
            .inner
            .request("project.bot.readConversation", params)
            .await?;
        Ok(decode_read_conversation(&raw))
    }

    /// Stream-stage a user-selected local file path through Core (`attachments.ingest_path`).
    /// Core enforces symlink/path/size checks and returns canonical metadata + content digest.
    pub async fn ingest_attachment_path(
        &self,
        ws: &str,
        path: &str,
        id: Option<&str>,
        name: Option<&str>,
        mime_type: Option<&str>,
    ) -> Result<ComposerAttachmentPayload, String> {
        let mut params = json!({"workspaceId": ws, "path": path});
        if let Some(id) = id.filter(|s| !s.trim().is_empty()) {
            params["id"] = json!(id);
        }
        if let Some(name) = name.filter(|s| !s.trim().is_empty()) {
            params["name"] = json!(name);
        }
        if let Some(mime) = mime_type.filter(|s| !s.trim().is_empty()) {
            params["mimeType"] = json!(mime);
        }
        let result = self
            .inner
            .request("attachments.ingest_path", params)
            .await
            .map_err(|_| "ATTACHMENT_INGEST_FAILED".to_owned())?;
        if result["ok"] != true {
            return Err(result["code"]
                .as_str()
                .unwrap_or("ATTACHMENT_INGEST_FAILED")
                .to_owned());
        }
        let att = &result["attachment"];
        let kind = match att["kind"].as_str().unwrap_or("file") {
            "image" => AttachmentKind::Image,
            "text" => AttachmentKind::Text,
            "file" => AttachmentKind::File,
            _ => AttachmentKind::Unsupported,
        };
        Ok(ComposerAttachmentPayload {
            id: att["id"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| id.unwrap_or("attachment").to_owned()),
            name: att["name"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| name.unwrap_or("attachment.bin").to_owned()),
            mime_type: att["mimeType"]
                .as_str()
                .unwrap_or("application/octet-stream")
                .to_owned(),
            size_bytes: att["size"].as_u64().unwrap_or(0),
            text: None,
            blob_digest: att["blobDigest"].as_str().map(str::to_owned),
            draft_blob_digest: att["draftBlobDigest"].as_str().map(str::to_owned),
            kind,
            local_path: None,
            data_url: None,
        })
    }

    /// Import only the path from a native paste/drop. Core enforces path, type
    /// and size checks, then returns the digest used by the history reader.
    pub(crate) async fn ingest_selected_image(
        &self,
        ws: &str,
        path: &str,
    ) -> Option<(String, String)> {
        let result = self
            .inner
            .request(
                "attachments.ingest_path",
                json!({"workspaceId":ws,"path":path}),
            )
            .await
            .ok()?;
        let image = &result["attachment"];
        if result["ok"] != true || image["kind"] != "image" {
            return None;
        }
        Some((
            image["blobDigest"].as_str()?.into(),
            image["mimeType"].as_str()?.into(),
        ))
    }

    /// Read only the verified blob of a visible history image.
    pub async fn read_input_image(
        &self,
        workspace_id: &str,
        digest: &str,
        mime: &str,
    ) -> Option<String> {
        let result = self
            .inner
            .request(
                crate::rpc::READ_INPUT_IMAGE,
                json!({"workspaceId":workspace_id,"blobDigest":digest,"mimeType":mime}),
            )
            .await
            .ok()?;
        if result["ok"] != true {
            return None;
        }
        result["dataUrl"]
            .as_str()
            .filter(|v| v.starts_with("data:image/"))
            .map(str::to_owned)
    }

    /// Submits a human message with optional quote, attachments, or runtime override (`project.bot.submitInput`).
    pub async fn submit_input(
        &self,
        req: &SubmitInputRequest,
    ) -> Result<SubmitInputResponse, LocalCoreError> {
        let params = serde_json::to_value(req).map_err(|err| LocalCoreError::Protocol {
            message: format!("failed serializing SubmitInputRequest: {err}"),
        })?;
        self.call_typed("project.bot.submitInput", params).await
    }

    pub async fn retry_delivery(&self, workspace_id: &str) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "project.bot.retry",
                json!({"workspaceId":workspace_id,"delivery":true}),
            )
            .await
    }
    /// Retries a failed turn in place (`project.bot.retry`).
    pub async fn retry_turn(
        &self,
        workspace_id: &str,
        turn_id: &str,
    ) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "project.bot.retry",
                json!({ "workspaceId": workspace_id, "turnId": turn_id }),
            )
            .await
    }

    /// Starts a new logical conversation boundary for a Bot (`project.bot.newConversation`).
    pub async fn new_conversation(&self, workspace_id: &str) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "project.bot.newConversation",
                json!({ "workspaceId": workspace_id }),
            )
            .await
    }

    /// Marks a Bot conversation as read (`project.bot.markRead`).
    pub async fn mark_read(&self, workspace_id: &str) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "project.bot.markRead",
                json!({ "workspaceId": workspace_id }),
            )
            .await
    }

    /// Approves or denies a direct tool authorization card (`project.bot.decideApproval`).
    pub async fn decide_approval(
        &self,
        req: &DecideApprovalRequest,
    ) -> Result<Value, LocalCoreError> {
        let params = serde_json::to_value(req).map_err(|err| LocalCoreError::Protocol {
            message: format!("failed serializing DecideApprovalRequest: {err}"),
        })?;
        self.inner
            .request("project.bot.decideApproval", params)
            .await
    }

    /// Confirms or revokes an obligation grant card (`project.bot.decideObligation`).
    pub async fn decide_obligation(
        &self,
        req: &DecideObligationRequest,
    ) -> Result<Value, LocalCoreError> {
        let params = serde_json::to_value(req).map_err(|err| LocalCoreError::Protocol {
            message: format!("failed serializing DecideObligationRequest: {err}"),
        })?;
        self.inner
            .request("project.bot.decideObligation", params)
            .await
    }

    /// Executes a handoff card action (`project.bot.actHandoffCard`).
    pub async fn act_handoff_card(
        &self,
        workspace_id: &str,
        handoff_id: &str,
        action: &str,
    ) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "project.bot.actHandoffCard",
                json!({
                    "workspaceId": workspace_id,
                    "handoffId": handoff_id,
                    "action": action,
                }),
            )
            .await
    }

    /// Reads an offline inline canvas document referenced by `::peer-canvas{file="..."}`.
    pub async fn read_inline_canvas(
        &self,
        req: &ReadInlineCanvasRequest,
    ) -> Result<ReadInlineCanvasResponse, LocalCoreError> {
        let params = serde_json::to_value(req).map_err(|err| LocalCoreError::Protocol {
            message: format!("failed serializing ReadInlineCanvasRequest: {err}"),
        })?;
        self.call_typed("project.inline_canvas.read", params).await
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
            self.inner.request("runtime.list", json!({})),
            self.read_domain("runtime.instances.list", json!({})),
            self.read_domain("runtime.manifests.list", json!({})),
            self.read_domain("classic.llm.catalog", json!({})),
            self.read_domain("classic.llm.providers.groups", json!({})),
            self.read_domain("runtime.instances.probe", json!({ "all": true })),
        );
        let mut probes = Vec::new();
        if let Ok(all_p) = all_probes_res {
            probes.push(all_p);
        } else {
            let (peer_probe, codex_probe, claude_probe) = tokio::join!(
                self.inner
                    .request("runtime.probe", json!({ "kind": "peer" })),
                self.inner
                    .request("runtime.probe", json!({ "kind": "codex" })),
                self.inner
                    .request("runtime.probe", json!({ "kind": "claude_code" })),
            );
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
            llm_catalog_res.ok().as_ref(),
            llm_groups_res.ok().as_ref(),
        ))
    }

    /// Switches engine/model/reasoning-effort seamlessly in place without locking or splitting
    /// the conversation (`project.conversation.setRuntime`).
    pub async fn set_conversation_runtime(
        &self,
        req: &SetConversationRuntimeRequest,
    ) -> Result<Value, LocalCoreError> {
        let params = serde_json::to_value(req).map_err(|err| LocalCoreError::Protocol {
            message: format!("failed serializing SetConversationRuntimeRequest: {err}"),
        })?;
        self.inner
            .request("project.conversation.setRuntime", params)
            .await
    }

    /// Reads workspace execution permission access policy (`project.access.read`).
    pub async fn read_access_policy(
        &self,
        workspace_id: &str,
    ) -> Result<WorkspaceAccessLevel, LocalCoreError> {
        self.access_revision(workspace_id).await.map(|p| p.0)
    }
    pub async fn access_revision(
        &self,
        id: &str,
    ) -> Result<(WorkspaceAccessLevel, u64), LocalCoreError> {
        let v = self
            .inner
            .request("project.access.read", json!({"workspaceId":id}))
            .await?;
        let policy = &v["policy"];
        if v["ok"] == true
            && policy["workspaceId"] == id
            && let Some(revision) = policy["revision"].as_u64()
            && let Some(raw) = policy["accessLevel"].as_str()
        {
            let level = WorkspaceAccessLevel::from_api_str(raw);
            if level.as_api_str() == raw {
                return Ok((level, revision));
            }
        }
        Err(LocalCoreError::Protocol {
            message: "Invalid project policy".into(),
        })
    }
    pub async fn update_access_policy(
        &self,
        id: &str,
        level: WorkspaceAccessLevel,
        revision: u64,
    ) -> Result<Value, LocalCoreError> {
        self.inner.request("project.access.update",json!({"workspaceId":id,"accessLevel":level.as_api_str(),"expectedRevision":revision})).await
    }

    /// Queries Git worktrees and default baseline branches (`project.git.overview`).
    pub async fn git_overview(
        &self,
        workspace_id: &str,
    ) -> Result<GitOverviewState, LocalCoreError> {
        let raw = self
            .inner
            .request(
                "project.git.overview",
                json!({ "workspaceId": workspace_id }),
            )
            .await?;
        Ok(decode_git_overview(&raw))
    }

    /// Lists candidate baseline branches for a repo (`project.git.branches`).
    pub async fn git_branches(
        &self,
        workspace_id: &str,
        repo_key: &str,
    ) -> Result<(Option<String>, Vec<String>), LocalCoreError> {
        let raw = self
            .inner
            .request(
                "project.git.branches",
                json!({ "workspaceId": workspace_id, "repoKey": repo_key }),
            )
            .await?;
        let keys = ["branches", "baselines", "candidates", "items"];
        if raw["ok"] == false || !keys.iter().any(|key| raw[*key].is_array()) {
            return Err(LocalCoreError::Protocol {
                message: raw["code"]
                    .as_str()
                    .unwrap_or("invalid git branches response")
                    .into(),
            });
        }
        let current = raw["current"].as_str().map(short_branch_name);
        let mut branches = Vec::new();
        for key in keys {
            if let Some(arr) = raw.get(key).and_then(Value::as_array) {
                for item in arr {
                    if let Some(name) = item
                        .as_str()
                        .or_else(|| item.get("name").and_then(Value::as_str))
                        .or_else(|| item.get("ref").and_then(Value::as_str))
                    {
                        branches.push(short_branch_name(name));
                    }
                }
            }
        }
        Ok((current, branches))
    }

    /// Records the default baseline branch for future worktrees without mutating the main
    /// repository checkout (`project.git.set_default_base`).
    pub async fn git_set_default_base(
        &self,
        workspace_id: &str,
        repo_key: &str,
        base_ref: &str,
    ) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "project.git.set_default_base",
                json!({
                    "workspaceId": workspace_id,
                    "repoKey": repo_key,
                    "baseRef": base_ref,
                }),
            )
            .await
    }

    /// Requests an ADR 115 ghost input prediction (`input_prediction.request`).
    pub async fn request_input_prediction(
        &self,
        req: &InputPredictionRequest,
    ) -> Result<Option<InputPredictionCandidate>, LocalCoreError> {
        let params = serde_json::to_value(req).map_err(|err| LocalCoreError::Protocol {
            message: format!("failed serializing InputPredictionRequest: {err}"),
        })?;
        let raw = self
            .inner
            .request("input_prediction.request", params)
            .await?;
        Ok(decode_input_prediction(
            &req.request_id,
            req.draft_version,
            &raw,
        ))
    }

    /// Cancels an in-flight input prediction (`input_prediction.cancel`).
    pub async fn cancel_input_prediction(
        &self,
        composer_instance_id: &str,
    ) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "input_prediction.cancel",
                json!({ "composerInstanceId": composer_instance_id }),
            )
            .await
    }

    pub async fn new_group_conversation(
        &self,
        id: &str,
        op: &str,
    ) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "group.chat.newConversation",
                json!({"groupChatId":id,"operationId":op}),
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
        let mut map = serde_json::Map::new();
        map.insert("groupChatId".to_owned(), json!(group_chat_id));
        map.insert("limit".to_owned(), json!(limit));
        if let Some(cursor) = before_cursor {
            map.insert("beforeCursor".to_owned(), json!(cursor));
        }
        if let Some(seq) = after_seq {
            map.insert("afterSeq".to_owned(), json!(seq));
        }
        let raw = self
            .inner
            .request("group.chat.window", Value::Object(map))
            .await?;
        Ok(decode_group_window(&raw))
    }

    /// Creates a new 2–6 member multi-Bot group chat (`group.chat.create`).
    pub async fn create_group_chat(
        &self,
        req: &CreateGroupChatRequest,
    ) -> Result<GroupMutationResponse, LocalCoreError> {
        let params = serde_json::to_value(req).map_err(|err| LocalCoreError::Protocol {
            message: format!("failed serializing CreateGroupChatRequest: {err}"),
        })?;
        self.call_typed("group.chat.create", params).await
    }

    /// Updates a multi-Bot group chat's title, description, or members (`group.chat.update`).
    pub async fn update_group_chat(
        &self,
        req: &UpdateGroupChatRequest,
    ) -> Result<GroupMutationResponse, LocalCoreError> {
        let params = serde_json::to_value(req).map_err(|err| LocalCoreError::Protocol {
            message: format!("failed serializing UpdateGroupChatRequest: {err}"),
        })?;
        self.call_typed("group.chat.update", params).await
    }

    /// Archives/deletes a multi-Bot group chat (`group.chat.archive`).
    pub async fn archive_group_chat(
        &self,
        req: &ArchiveGroupChatRequest,
    ) -> Result<GroupMutationResponse, LocalCoreError> {
        let params = serde_json::to_value(req).map_err(|err| LocalCoreError::Protocol {
            message: format!("failed serializing ArchiveGroupChatRequest: {err}"),
        })?;
        self.call_typed("group.chat.archive", params).await
    }

    /// Sends a message with structured `@mention` targets into a group chat (`group.chat.send`).
    pub async fn send_group_message(
        &self,
        req: &SendGroupChatRequest,
    ) -> Result<Value, LocalCoreError> {
        let params = serde_json::to_value(req).map_err(|err| LocalCoreError::Protocol {
            message: format!("failed serializing SendGroupChatRequest: {err}"),
        })?;
        self.inner.request("group.chat.send", params).await
    }

    /// High-priority cancel for an active multi-Bot group turn (`group.chat.cancel`).
    pub async fn cancel_group_turn(
        &self,
        req: &CancelGroupTurnRequest,
    ) -> Result<Value, LocalCoreError> {
        let params = serde_json::to_value(req).map_err(|err| LocalCoreError::Protocol {
            message: format!("failed serializing CancelGroupTurnRequest: {err}"),
        })?;
        self.call_control("group.chat.cancel", params).await
    }

    /// Hydrates a complete idempotent bootstrap snapshot (used on initial connect,
    /// reconnect generation bump, and `ResyncRequired`).
    pub async fn bootstrap(&self) -> Result<BootstrapSnapshot, LocalCoreError> {
        self.roster(false).await
    }
    pub(crate) async fn initial_roster(&self) -> Result<BootstrapSnapshot, LocalCoreError> {
        self.roster(true).await
    }
    async fn roster(&self, defer_groups: bool) -> Result<BootstrapSnapshot, LocalCoreError> {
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

        let (settings_res, bots_res, groups_res, prefs_res) = tokio::join!(
            async {
                if defer_groups {
                    let mut raw = self
                        .read_domain("settings.get", json!({"initialRoster":true}))
                        .await?;
                    if raw["configuredWorkspaces"].is_array() && raw["settings"].is_object() {
                        return Ok::<_, LocalCoreError>((
                            Self::decode_settings(raw["settings"].take())?,
                            Self::decode_workspaces(raw["configuredWorkspaces"].take())?,
                        ));
                    }
                    // A compatible earlier daemon may ignore the optional projection.
                    return Ok((
                        Self::decode_settings(raw)?,
                        self.list_workspaces().await.unwrap_or_default(),
                    ));
                }
                Ok((
                    self.get_settings().await?,
                    self.list_workspaces().await.unwrap_or_default(),
                ))
            },
            self.call_typed::<BotListResponse>(
                "project.bot.list",
                json!({"initialRoster":defer_groups})
            ),
            async {
                if defer_groups {
                    None
                } else {
                    self.list_groups().await.ok()
                }
            },
            self.get_global_preferences()
        );
        let (settings, workspaces) = settings_res?;
        let bots = Self::resolve_roster(bots_res?, &workspaces)?;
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
    pub async fn matter_list(&self, workspace_id: &str) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "project.matter.list",
                json!({ "workspaceId": workspace_id, "version": 1 }),
            )
            .await
    }

    /// A bounded snapshot for inline decisions, without the run archive or event stream.
    pub(crate) async fn decision_detail(
        &self,
        req: &MatterGetRequest,
    ) -> Result<Option<MatterDetailSnapshot>, LocalCoreError> {
        let raw = self
            .inner
            .request("project.matter.get", req.to_params())
            .await?;
        Ok(decode_matter_detail(&req.workspace_id, &raw))
    }

    /// Reads complete Matter details (`project.matter.get`), including runs and paginated events.
    pub async fn matter_get(
        &self,
        req: &MatterGetRequest,
    ) -> Result<Option<MatterDetailSnapshot>, LocalCoreError> {
        let raw = self
            .inner
            .request("project.matter.get", req.to_params())
            .await?;
        let mut detail = decode_matter_detail(&req.workspace_id, &raw);
        if let Some(d) = &mut detail {
            let mut offset = raw["nextRunOffset"].as_u64();
            let mut ids = d
                .runs
                .iter()
                .map(|run| run.route_key(&req.workspace_id))
                .collect::<std::collections::HashSet<_>>();
            while let Some(next) = offset {
                let mut params = req.to_params();
                params["page"]["runOffset"] = json!(next);
                params["page"]["runLimit"] = json!(100);
                let page = self.inner.request("project.matter.get", params).await?;
                let Some(more) = decode_matter_detail(&req.workspace_id, &page) else {
                    break;
                };
                if more.revision != d.revision || more.runs.is_empty() {
                    break;
                }
                d.run_times.extend(more.run_times);
                d.runs.extend(
                    more.runs
                        .into_iter()
                        .filter(|r| ids.insert(r.route_key(&req.workspace_id))),
                );
                offset = page["nextRunOffset"].as_u64().filter(|n| *n > next);
            }
            let events = self
                .matter_events(&req.workspace_id, &req.matter_id, 0, 200)
                .await?;
            matter::merge_matter_events(d, events);
            // Only hydrate the latest result. Older sessions are verified on opening
            // their workspace, avoiding an unbounded request per timeline entry.
            if !d.is_terminal()
                && !d.finalization_retryable
                && let Some(r) = d
                    .runs
                    .iter()
                    .filter(|r| !r.is_active() && !r.is_failed() && !r.session_id.is_empty())
                    .max_by_key(|r| {
                        d.run_times
                            .get(&r.run_id)
                            .and_then(|t| crate::local_time::instant(&t.1))
                    })
                && let Ok(report) = self
                    .inner
                    .request(
                        "project.bot.getSession",
                        json!({"sessionId":r.session_id,"detail":"report"}),
                    )
                    .await
            {
                let s = &report["session"];
                if r.review_key(&d.workspace_id).verified(s).is_some()
                    && s["matterId"].as_str().is_none_or(|id| id == d.matter_id)
                {
                    let mut binding = json!({});
                    for field in [
                        "workspaceId",
                        "sessionId",
                        "conversationId",
                        "followUpEpoch",
                        "reviewRevision",
                        "resultId",
                    ] {
                        binding[field] = s[field].clone();
                    }
                    d.review_target = Some((r.route_key(&d.workspace_id), binding));
                }
            }
        }
        Ok(detail)
    }

    pub(crate) async fn older_activity(
        &self,
        ws: &str,
        id: &str,
        cursor: &Value,
        revision: u64,
    ) -> Result<(Vec<MatterCollaborationEvent>, Value), LocalCoreError> {
        let page=self.inner.request("project.matter.get",json!({"workspaceId":ws,"matterId":id,"version":1,"page":{"activityCursor":cursor,"activityLimit":50,"runLimit":1}})).await?;
        let next = &page["activityPage"]["nextCursor"];
        if page["ok"] != true
            || !page["activityPage"]["items"].is_array()
            || page["matter"]["revision"] != revision
            || next == cursor
        {
            return Err(LocalCoreError::Protocol {
                message: "stale activity cursor".into(),
            });
        }
        Ok((decode_matter_events(&page), next.clone()))
    }
    /// Reads a Matter collaboration artifact such as `spec.md`, `report.md`, or `diff.json`
    /// (`project.matter.read_artifact`).
    pub async fn matter_read_artifact(
        &self,
        req: &MatterReadArtifactRequest,
    ) -> Result<String, LocalCoreError> {
        let raw = self
            .inner
            .request("project.matter.read_artifact", req.to_params())
            .await?;
        Ok(raw
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned())
    }

    /// Reads paginated collaboration & decision events (`project.matter.events`).
    pub async fn matter_events(
        &self,
        workspace_id: &str,
        matter_id: &str,
        after_seq: i64,
        limit: u32,
    ) -> Result<Vec<MatterCollaborationEvent>, LocalCoreError> {
        let mut after = after_seq;
        let mut out = Vec::new();
        loop {
            let raw=self.inner.request("project.matter.events",json!({"workspaceId":workspace_id,"matterId":matter_id,"afterSeq":after,"limit":limit,"version":1})).await?;
            let invalid = || LocalCoreError::Protocol {
                message: "invalid matter event page".into(),
            };
            if raw["ok"] != true || raw["matterId"] != matter_id {
                return Err(invalid());
            }
            let latest = raw["latestSeq"].as_i64().ok_or_else(invalid)?;
            if latest <= after {
                break;
            }
            let next = raw["events"]
                .as_array()
                .and_then(|a| a.last())
                .and_then(|v| v["seq"].as_i64())
                .filter(|n| *n > after)
                .ok_or_else(invalid)?;
            out.extend(decode_matter_events(&raw));
            after = next;
            if after >= latest {
                break;
            }
        }
        Ok(out)
    }

    /// Exports a full Matter Markdown dossier (`project.matter.export_markdown`).
    pub async fn matter_export_markdown(
        &self,
        workspace_id: &str,
        matter_id: &str,
    ) -> Result<String, LocalCoreError> {
        let raw = self
            .inner
            .request(
                "project.matter.export_markdown",
                json!({
                    "workspaceId": workspace_id,
                    "matterId": matter_id,
                    "version": 1,
                }),
            )
            .await?;
        Ok(raw
            .get("markdown")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned())
    }

    /// Previews closing requirements & active blockers (`project.matter.close_preview`).
    pub async fn matter_close_preview(
        &self,
        workspace_id: &str,
        matter_id: &str,
    ) -> Result<MatterClosePreviewResponse, LocalCoreError> {
        let raw = self
            .inner
            .request(
                "project.matter.close_preview",
                json!({
                    "workspaceId": workspace_id,
                    "matterId": matter_id,
                    "version": 1,
                }),
            )
            .await?;
        Ok(decode_close_preview(&raw))
    }

    /// Closes a Matter normally once closing blockers are cleared (`project.matter.close`).
    pub async fn matter_close(&self, req: &MatterCloseRequest) -> Result<Value, LocalCoreError> {
        let mut params = serde_json::Map::new();
        params.insert("workspaceId".to_owned(), json!(req.workspace_id));
        params.insert("matterId".to_owned(), json!(req.matter_id));
        params.insert("revision".to_owned(), json!(req.revision));
        if let Some(br) = req.brief_revision {
            params.insert("briefRevision".to_owned(), json!(br));
        }
        params.insert("operationId".to_owned(), json!(req.operation_id));
        if let Some(ref s) = req.summary {
            params.insert("summary".to_owned(), json!(s));
        }
        params.insert("version".to_owned(), json!(1));
        self.inner
            .request("project.matter.close", Value::Object(params))
            .await
    }

    pub async fn fenced_checkouts(&self, ws: &str) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "project.worktree.listFencedCleanupCandidates",
                json!({"workspaceId":ws}),
            )
            .await
    }
    pub async fn owner_remove_checkout(
        &self,
        ws: &str,
        id: &str,
        action: crate::state::CheckoutAction,
    ) -> Result<Value, LocalCoreError> {
        let (remove, allow_dirty) = match action {
            crate::state::CheckoutAction::RemoveDirectory { allow_dirty } => (true, allow_dirty),
            crate::state::CheckoutAction::ClearRecord => (false, false),
        };
        self.inner.request("project.worktree.ownerClearFenceAndRemove",json!({"workspaceId":ws,"worktreeId":id,"ownerConfirmedNoLiveProcess":true,"allowDirty":allow_dirty,"removeDirectory":remove})).await
    }

    pub async fn review_worker_exit(
        &self,
        workspace: &str,
        session: &str,
    ) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "project.bot.requestClaimClosure",
                json!({"workspaceId":workspace,"sessionId":session}),
            )
            .await
    }

    /// Force-closes a Matter while preserving all active closing blockers in the audit log
    /// (`project.matter.force_close`).
    pub async fn matter_force_close(
        &self,
        req: &MatterForceCloseRequest,
    ) -> Result<Value, LocalCoreError> {
        let mut params = serde_json::Map::new();
        params.insert("workspaceId".to_owned(), json!(req.workspace_id));
        params.insert("matterId".to_owned(), json!(req.matter_id));
        params.insert("revision".to_owned(), json!(req.revision));
        if let Some(br) = req.brief_revision {
            params.insert("briefRevision".to_owned(), json!(br));
        }
        params.insert("operationId".to_owned(), json!(req.operation_id));
        params.insert("force".to_owned(), json!(true));
        params.insert("forceReason".to_owned(), json!(req.force_reason));
        params.insert("reconcileUnknown".to_owned(), json!(req.reconcile_unknown));
        params.insert("version".to_owned(), json!(1));
        self.inner
            .request("project.matter.force_close", Value::Object(params))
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
    ) -> Result<Value, LocalCoreError> {
        let mut params = serde_json::Map::new();
        params.insert("workspaceId".to_owned(), json!(workspace_id));
        params.insert("matterId".to_owned(), json!(matter_id));
        params.insert("revision".to_owned(), json!(revision));
        if let Some(br) = brief_revision {
            params.insert("briefRevision".to_owned(), json!(br));
        }
        params.insert("operationId".to_owned(), json!(operation_id));
        params.insert("reason".to_owned(), json!(reason));
        params.insert("version".to_owned(), json!(1));
        self.inner
            .request("project.matter.reopen", Value::Object(params))
            .await
    }

    /// Requests a revision pass on a Matter (`project.matter.request_revision`).
    pub async fn matter_request_revision(
        &self,
        req: &MatterRequestRevisionRequest,
    ) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "project.matter.request_revision",
                json!({
                    "workspaceId": req.workspace_id,
                    "matterId": req.matter_id,
                    "expectedRevision": req.expected_revision,
                    "body": req.body,
                    "mustFix": req.must_fix,
                    "operationId": req.operation_id,
                    "version": 1,
                }),
            )
            .await
    }

    /// Hands off Matter execution to another configured runtime engine (`project.matter.handoff_runtime`).
    pub async fn matter_handoff_runtime(
        &self,
        req: &MatterHandoffRuntimeRequest,
    ) -> Result<Value, LocalCoreError> {
        let mut params = serde_json::Map::new();
        params.insert("workspaceId".to_owned(), json!(req.workspace_id));
        params.insert("matterId".to_owned(), json!(req.matter_id));
        params.insert("operationId".to_owned(), json!(req.operation_id));
        params.insert("targetRuntime".to_owned(), json!(req.target_runtime));
        params.insert("instruction".to_owned(), json!(req.instruction));
        let preview=self.inner.request("project.matter.handoff_runtime_preview",json!({"workspaceId":req.workspace_id,"matterId":req.matter_id,"version":1,"targetRuntime":req.target_runtime})).await?;
        let token = preview["previewToken"]
            .as_str()
            .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(|| LocalCoreError::Protocol {
                message: "handoff preview unavailable".into(),
            })?;
        params.insert("previewToken".into(), json!(token));
        let rev = req
            .revision
            .filter(|n| *n > 0)
            .ok_or_else(|| LocalCoreError::Protocol {
                message: "stale handoff".into(),
            })?;
        params.insert("revision".into(), json!(rev));
        params.insert("version".to_owned(), json!(1));
        self.inner
            .request("project.matter.handoff_runtime", Value::Object(params))
            .await
    }

    /// Resolves managed worktree delivery / integration / conflict actions (`project.worktree.handoff_resolve`).
    pub async fn worktree_handoff_resolve(
        &self,
        req: &MatterWorktreeHandoffRequest,
    ) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "project.worktree.handoff_resolve",
                json!({
                    "workspaceId": req.workspace_id,
                    "matterId": req.matter_id,
                    "operationId": req.operation_id,
                    "action": req.action,
                    "cleanup_worktree": req.cleanup_worktree,
                }),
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
        let mut params = serde_json::Map::new();
        params.insert("absPath".to_owned(), json!(abs_path));
        if let Some(root) = workspace_root {
            params.insert("workspaceRoot".to_owned(), json!(root));
        }
        let raw = self
            .inner
            .request("fs.read_dir", Value::Object(params))
            .await?;
        Ok(decode_read_dir(&raw, workspace_root.unwrap_or(abs_path)))
    }

    /// Reads a scoped workspace file or approved external preview file (`file.read`).
    pub async fn file_read(
        &self,
        abs_path: &str,
        workspace_root: Option<&str>,
        preview_token: Option<&str>,
    ) -> Result<ReadFileResponse, LocalCoreError> {
        let mut params = serde_json::Map::new();
        params.insert("absPath".to_owned(), json!(abs_path));
        if let Some(root) = workspace_root {
            params.insert("workspaceRoot".to_owned(), json!(root));
        }
        if let Some(token) = preview_token {
            params.insert("previewToken".to_owned(), json!(token));
        }
        let raw = self
            .inner
            .request("file.read", Value::Object(params))
            .await?;
        Ok(decode_file_read(&raw))
    }

    /// Requests or confirms a one-time external read-only preview token (`file.request_preview`).
    pub async fn file_request_preview(
        &self,
        workspace_id: &str,
        conversation_id: &str,
        path: &str,
        challenge: Option<&str>,
    ) -> Result<Value, LocalCoreError> {
        let mut params = serde_json::Map::new();
        params.insert(
            "reference".to_owned(),
            json!({
                "workspaceId": workspace_id,
                "path": path,
                "kind": "file",
            }),
        );
        params.insert("senderId".into(), json!("nsh-workbench"));
        params.insert("conversationId".to_owned(), json!(conversation_id));
        if let Some(ch) = challenge {
            params.insert("challenge".to_owned(), json!(ch));
        }
        self.inner
            .request("file.request_preview", Value::Object(params))
            .await
    }

    /// Reads Git diff patch for a workspace file (`git.diff`).
    pub async fn git_diff(
        &self,
        workspace_root: &str,
        rel_path: Option<&str>,
        comparison: Option<&str>,
    ) -> Result<String, LocalCoreError> {
        let mut params = serde_json::Map::new();
        params.insert("workspaceRoot".to_owned(), json!(workspace_root));
        if let Some(rp) = rel_path {
            params.insert("relPath".to_owned(), json!(rp));
        }
        if let Some(cmp) = comparison {
            params.insert("comparison".to_owned(), json!(cmp));
        }
        let raw = self
            .inner
            .request("git.diff", Value::Object(params))
            .await?;
        Ok(raw
            .get("diffText")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned())
    }

    /// Reads Git diff patch across a commit range (`git.diff_range`).
    pub async fn git_diff_range(
        &self,
        workspace_root: &str,
        from_ref: &str,
        to_ref: Option<&str>,
    ) -> Result<String, LocalCoreError> {
        let mut params = serde_json::Map::new();
        params.insert("workspaceRoot".to_owned(), json!(workspace_root));
        params.insert("fromRef".to_owned(), json!(from_ref));
        if let Some(tr) = to_ref {
            params.insert("toRef".to_owned(), json!(tr));
        }
        let raw = self
            .inner
            .request("git.diff_range", Value::Object(params))
            .await?;
        Ok(raw
            .get("diffText")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned())
    }

    /// Reads project Git status summary (`project.git.status`).
    pub async fn project_git_status(&self, workspace_id: &str) -> Result<Value, LocalCoreError> {
        self.inner
            .request("project.git.status", json!({ "workspaceId": workspace_id }))
            .await
    }

    /// Lists versioned Pages (`page.list`).
    pub async fn page_list(
        &self,
        owner_bot_id: Option<&str>,
    ) -> Result<Vec<WorkbenchPageSummary>, LocalCoreError> {
        let params = match owner_bot_id {
            Some(owner) => json!({ "botId": owner, "kind":"document" }),
            None => json!({}),
        };
        let raw = self.inner.request("page.list", params).await?;
        Ok(decode_page_list(&raw))
    }

    /// Reads a Page body at optional historical revision (`page.get`).
    pub async fn page_get(
        &self,
        page_id: &str,
        revision: Option<u64>,
    ) -> Result<Value, LocalCoreError> {
        let mut params = serde_json::Map::new();
        params.insert("pageId".to_owned(), json!(page_id));
        if let Some(rev) = revision {
            params.insert("revision".to_owned(), json!(rev));
        }
        self.inner.request("page.get", Value::Object(params)).await
    }

    /// Lists revision history for a Page (`page.revisions`).
    pub async fn page_revisions(&self, page_id: &str) -> Result<Value, LocalCoreError> {
        self.inner
            .request("page.revisions", json!({ "pageId": page_id }))
            .await
    }

    pub async fn resource_edit_list(&self, workspace_id: &str) -> Result<Value, LocalCoreError> {
        self.inner.request("resource_edit.list",json!({"senderId":"nsh-workbench","senderRole":"main","request":{"workspaceId":workspace_id}})).await
    }
    pub async fn interactive_read_state(
        &self,
        workspace_id: &str,
        conversation_id: &str,
        result_id: &str,
        content_version: &str,
    ) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "interactive_results.read_state",
                json!({
                    "reference": {
                        "owner": {
                            "workspaceId": workspace_id,
                            "conversationId": conversation_id,
                        },
                        "resultId": result_id,
                        "contentVersion": content_version,
                    }
                }),
            )
            .await
    }

    // ── Wave 4: Settings, Runtimes, Providers, OAuth, Routing, Usage, Security, Remote, Bot Profile, Automations, Skills/MCP, Search ──

    /// Updates arbitrary settings fields (`settings.update`).
    pub async fn update_settings_patch(&self, patch: Value) -> Result<Value, LocalCoreError> {
        self.inner.request("settings.update", patch).await
    }

    /// Sets UI display locale (`locale.set`).
    pub async fn set_locale(&self, locale: &str) -> Result<Value, LocalCoreError> {
        self.inner
            .request("locale.set", json!({ "locale": locale }))
            .await
    }

    /// Reads redacted developer diagnostics (`developer_settings.diagnostics`).
    pub async fn developer_diagnostics(&self) -> Result<Value, LocalCoreError> {
        self.inner
            .request("developer_settings.diagnostics", json!({}))
            .await
    }

    /// Lists runtime manifests (`runtime.manifests.list`).
    pub async fn runtime_manifests_list(&self) -> Result<Value, LocalCoreError> {
        self.read_domain("runtime.manifests.list", json!({})).await
    }

    /// Lists runtime instances (`runtime.instances.list`).
    pub async fn runtime_instances_list(&self) -> Result<Value, LocalCoreError> {
        self.read_domain("runtime.instances.list", json!({})).await
    }

    pub async fn runtime_upsert(
        &self,
        revision: u64,
        instance: Value,
    ) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "runtime.instances.upsert",
                json!({"expectedRevision":revision,"instance":instance}),
            )
            .await
    }
    pub async fn runtime_delete(&self, revision: u64, id: &str) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "runtime.instances.delete",
                json!({"expectedRevision":revision,"instanceId":id}),
            )
            .await
    }
    /// Sets default runtime instance (`runtime.instances.setDefault`).
    pub async fn runtime_set_default(
        &self,
        instance_id: &str,
        expected_revision: Option<u64>,
    ) -> Result<Value, LocalCoreError> {
        let mut map = serde_json::Map::new();
        map.insert("instanceId".to_owned(), json!(instance_id));
        if let Some(rev) = expected_revision {
            map.insert("expectedRevision".to_owned(), json!(rev));
        }
        self.inner
            .request("runtime.instances.setDefault", Value::Object(map))
            .await
    }

    /// Probes all configured & discovered runtime instances (`runtime.instances.probe`).
    pub async fn runtime_instances_probe_all(&self) -> Result<Value, LocalCoreError> {
        self.read_domain("runtime.instances.probe", json!({ "all": true }))
            .await
    }

    pub async fn probe_instance(&self, id: &str) -> Result<Value, LocalCoreError> {
        self.read_domain("runtime.instances.probe", json!({"instanceId":id}))
            .await
    }

    /// Reads runtime process pool status (`runtime.pool.status`).
    pub async fn runtime_pool_status(&self) -> Result<Value, LocalCoreError> {
        self.read_domain("runtime.pool.status", json!({})).await
    }

    /// Probes a runtime kind (`runtime.probe`).
    pub async fn runtime_probe(&self, kind: &str) -> Result<Value, LocalCoreError> {
        self.inner
            .request("runtime.probe", json!({ "kind": kind }))
            .await
    }

    /// Installs a managed runtime (`runtime.install`).
    pub async fn runtime_install(
        &self,
        manifest_id: &str,
        operation: &str,
        force: bool,
    ) -> Result<Value, LocalCoreError> {
        let mut payload = json!({ "manifestId": manifest_id,"operationId":operation });
        if force {
            payload["forceReinstall"] = json!(true);
        }
        self.inner
            .request_with_timeout("runtime.install", payload, Duration::from_secs(300))
            .await
    }

    /// Releases idle runtime pool processes (`runtime.pool.release`).
    pub async fn runtime_pool_release_all(&self) -> Result<Value, LocalCoreError> {
        self.inner
            .request("runtime.pool.release", json!({ "all": true }))
            .await
    }

    /// Lists configured LLM providers (`classic.llm.providers.list`).
    pub async fn llm_providers_list(&self) -> Result<Value, LocalCoreError> {
        self.read_domain("classic.llm.providers.list", json!({}))
            .await
    }

    /// Lists all configured LLM provider channel groups including empty channels (`classic.llm.providers.groups`).
    pub async fn llm_providers_groups(&self) -> Result<Value, LocalCoreError> {
        self.read_domain("classic.llm.providers.groups", json!({}))
            .await
    }

    /// Lists normalized Peer Core model catalog entries (`classic.llm.catalog`).
    pub async fn llm_catalog(&self) -> Result<Value, LocalCoreError> {
        self.read_domain("classic.llm.catalog", json!({})).await
    }

    /// Adds an LLM provider (`classic.llm.providers.add`).
    pub async fn llm_provider_add(&self, payload: Value) -> Result<Value, LocalCoreError> {
        self.inner
            .request("classic.llm.providers.add", payload)
            .await
    }

    /// Adds a model to an existing provider channel group (`classic.llm.providers.add_model`).
    pub async fn llm_provider_add_model(
        &self,
        group_id: &str,
        patch: Value,
    ) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "classic.llm.providers.add_model",
                json!({ "groupId": group_id, "patch": patch }),
            )
            .await
    }

    /// Updates an LLM provider (`classic.llm.providers.update`).
    pub async fn llm_provider_update(&self, payload: Value) -> Result<Value, LocalCoreError> {
        self.inner
            .request("classic.llm.providers.update", payload)
            .await
    }

    /// Removes a single LLM model entry (`classic.llm.providers.remove`).
    pub async fn llm_provider_remove(&self, provider_id: &str) -> Result<Value, LocalCoreError> {
        self.inner
            .request("classic.llm.providers.remove", json!({ "id": provider_id }))
            .await
    }

    /// Removes an entire LLM provider channel group (`classic.llm.providers.remove_group`).
    pub async fn llm_provider_remove_group(&self, group_id: &str) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "classic.llm.providers.remove_group",
                json!({ "groupId": group_id }),
            )
            .await
    }

    /// Marks one model config entry as the default Peer Core model (`classic.llm.providers.set_default`).
    pub async fn llm_provider_set_default(
        &self,
        provider_id: &str,
    ) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "classic.llm.providers.set_default",
                json!({ "id": provider_id }),
            )
            .await
    }

    /// Tests LLM provider connectivity (`classic.llm.providers.test`).
    pub async fn llm_provider_test(&self, provider_id: &str) -> Result<Value, LocalCoreError> {
        self.inner
            .request("classic.llm.providers.test", json!({ "id": provider_id }))
            .await
    }

    /// Lists / refreshes remote models for a provider channel (`classic.llm.models.list`).
    pub async fn llm_models_list(
        &self,
        provider_id: &str,
        force: bool,
    ) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "classic.llm.models.list",
                json!({ "id": provider_id, "force": force }),
            )
            .await
    }

    /// Starts an LLM OAuth session (`classic.llm.oauth.start`).
    pub async fn llm_oauth_start(&self, payload: Value) -> Result<Value, LocalCoreError> {
        self.inner.request("classic.llm.oauth.start", payload).await
    }

    /// Cancels a pending LLM OAuth session (`classic.llm.oauth.cancel`).
    pub async fn llm_oauth_cancel(
        &self,
        session_id: Option<&str>,
    ) -> Result<Value, LocalCoreError> {
        let params = match session_id {
            Some(id) => json!({ "sessionId": id }),
            None => json!({}),
        };
        self.inner.request("classic.llm.oauth.cancel", params).await
    }

    /// Reads pending LLM OAuth state (`classic.llm.oauth.pending`).
    pub async fn llm_oauth_pending(&self) -> Result<Value, LocalCoreError> {
        self.inner
            .request("classic.llm.oauth.pending", json!({}))
            .await
    }

    /// Reads model routing config (`model_routing.get`).
    pub async fn model_routing_get(&self) -> Result<Value, LocalCoreError> {
        self.read_domain("model_routing.get", json!({})).await
    }

    /// Updates model routing config (`model_routing.update`).
    pub async fn model_routing_update(&self, patch: Value) -> Result<Value, LocalCoreError> {
        self.inner.request("model_routing.update", patch).await
    }

    /// Reads four-layer unified usage snapshot (`usage.snapshot`).
    pub async fn usage_snapshot(&self) -> Result<Value, LocalCoreError> {
        self.usage_snapshot_refresh(false).await
    }

    pub(crate) async fn usage_snapshot_refresh(
        &self,
        force: bool,
    ) -> Result<Value, LocalCoreError> {
        self.read_domain("usage.snapshot", json!({"forceRefresh":force}))
            .await
    }

    pub async fn usage_activity(
        &self,
        query: &usage::activity::ActivityQuery,
    ) -> Result<Value, LocalCoreError> {
        self.read_domain("usage.snapshot", query.params()).await
    }
    pub async fn usage_official(
        &self,
        group: Option<&str>,
        force: bool,
    ) -> Result<Value, LocalCoreError> {
        let mut filters = json!({"limit":1});
        if let Some(id) = group {
            filters["groupId"] = json!(id);
        }
        self.read_domain("usage.snapshot",json!({"window":"30d","filters":filters,"includeLocalLedger":false,"refreshSubscription":group.is_some(),"refreshVendor":group.is_some(),"refreshRuntime":group.is_none(),"forceRefresh":force})).await
    }

    /// Reads classic usage summary stats (`classic.usage.stats`).
    pub async fn usage_stats(&self) -> Result<Value, LocalCoreError> {
        self.usage_stats_refresh(false).await
    }

    pub(crate) async fn usage_stats_refresh(&self, force: bool) -> Result<Value, LocalCoreError> {
        self.read_domain("classic.usage.stats", json!({"forceRefresh":force}))
            .await
    }

    /// Reads daily usage activity series (`classic.usage.daily`).
    pub async fn usage_daily(&self, range: &str) -> Result<Value, LocalCoreError> {
        self.usage_daily_refresh(range, false).await
    }

    pub(crate) async fn usage_daily_refresh(
        &self,
        range: &str,
        force: bool,
    ) -> Result<Value, LocalCoreError> {
        self.read_domain(
            "classic.usage.daily",
            json!({ "range": range,"forceRefresh":force }),
        )
        .await
    }

    /// Reads ADR 142 channel budget (`classic.usage.channelBudget`).
    pub async fn usage_channel_budget(&self, group_id: &str) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "classic.usage.channelBudget",
                json!({ "groupId": group_id }),
            )
            .await
    }

    /// Saves ADR 142 channel budget & billing calibration (`classic.usage.saveChannelBudget`).
    pub async fn usage_save_channel_budget(
        &self,
        group_id: &str,
        revision: &str,
        config: Value,
    ) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "classic.usage.saveChannelBudget",
                json!({
                    "groupId": group_id,
                    "revision": revision,
                    "config": config,
                }),
            )
            .await
    }

    /// Reads Vault summary (`vault.summary`).
    pub async fn vault_summary(&self) -> Result<Value, LocalCoreError> {
        self.inner.request("vault.summary", json!({})).await
    }

    /// Reads global rules (`vault.global_rules.get`).
    pub async fn vault_global_rules_get(&self) -> Result<Value, LocalCoreError> {
        self.read_domain("vault.global_rules.get", json!({})).await
    }

    /// Saves global rules (`vault.global_rules.set`).
    pub async fn vault_global_rules_set(
        &self,
        content: &str,
        expected_revision: Option<&str>,
    ) -> Result<Value, LocalCoreError> {
        let mut map = serde_json::Map::new();
        map.insert("content".to_owned(), json!(content));
        if let Some(rev) = expected_revision
            && !rev.is_empty()
        {
            map.insert("expectedRevision".to_owned(), json!(rev));
        }
        self.inner
            .request("vault.global_rules.set", Value::Object(map))
            .await
    }

    /// Lists Vault standing approval rules (`vault.rules.list`).
    pub async fn vault_rules_list(&self) -> Result<Value, LocalCoreError> {
        self.read_domain("vault.rules.list", json!({})).await
    }

    /// Revokes a standing approval rule (`vault.rules.revoke`).
    pub async fn vault_rule_revoke(
        &self,
        rule_id: &str,
        expected_revision: u64,
        operation_id: &str,
    ) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "vault.rules.revoke",
                json!({
                    "ruleId": rule_id,
                    "expectedRevision": expected_revision,
                    "operationId": operation_id,
                }),
            )
            .await
    }

    /// Reads OS execution sandbox baseline status (`sandbox.status`).
    pub async fn sandbox_status(&self) -> Result<Value, LocalCoreError> {
        self.read_domain("sandbox.status", json!({})).await
    }

    /// Lists configured OS sandbox hooks (`sandbox.hooks.list`).
    pub async fn sandbox_hooks_list(&self) -> Result<Value, LocalCoreError> {
        self.read_domain("sandbox.hooks.list", json!({})).await
    }

    /// Reads Computer Use policy (`computerUse.policy.get`).
    pub async fn computer_use_policy_get(&self) -> Result<Value, LocalCoreError> {
        self.read_domain("computerUse.policy.get", json!({ "version": 1 }))
            .await
    }

    /// Updates Computer Use policy (`computerUse.policy.update`).
    pub async fn computer_use_policy_update(&self, patch: Value) -> Result<Value, LocalCoreError> {
        self.inner.request("computerUse.policy.update", patch).await
    }

    /// Triggers Computer Use immediate emergency stop (`computerUse.emergencyStop`)
    /// over the high-priority control lane so it is never queued behind active turns.
    pub async fn computer_use_emergency_stop(&self) -> Result<Value, LocalCoreError> {
        self.call_control("computerUse.emergencyStop", json!({ "version": 1 }))
            .await
    }

    /// Reads ADR 155 mobile remote access status (`remoteAccess.status`).
    pub async fn remote_access_status(&self) -> Result<Value, LocalCoreError> {
        self.read_domain("remoteAccess.status", json!({})).await
    }

    /// Lists ADR 155 paired mobile devices (`remoteAccess.listDevices`).
    pub async fn remote_access_list_devices(&self) -> Result<Value, LocalCoreError> {
        self.read_domain("remoteAccess.listDevices", json!({}))
            .await
    }

    /// Updates ADR 155 remote access configuration (`remoteAccess.setConfig`).
    pub async fn remote_access_set_config(&self, patch: Value) -> Result<Value, LocalCoreError> {
        self.inner.request("remoteAccess.setConfig", patch).await
    }

    /// Creates a new ADR 155 mobile pairing QR session (`remoteAccess.createPairing`).
    pub async fn remote_access_create_pairing(&self) -> Result<Value, LocalCoreError> {
        self.inner
            .request("remoteAccess.createPairing", json!({}))
            .await
    }

    /// Revokes a paired ADR 155 mobile device (`remoteAccess.revokeDevice`).
    pub async fn remote_access_revoke_device(
        &self,
        device_id: &str,
    ) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "remoteAccess.revokeDevice",
                json!({ "deviceId": device_id }),
            )
            .await
    }

    /// Updates a Bot profile (display name, description, avatar parts, runtime) (`project.profile.update`).
    pub async fn update_bot_profile(&self, patch: Value) -> Result<Value, LocalCoreError> {
        self.inner.request("project.profile.update", patch).await
    }

    /// Creates a folder-bound project Bot (`project.bot.create` with `kind: "folder"`).
    pub async fn create_folder_bot(
        &self,
        display_name: &str,
        folder_path: &str,
    ) -> Result<BotMutationResponse, LocalCoreError> {
        self.call_typed(
            "project.bot.create",
            json!({
                "kind": "folder",
                "displayName": display_name,
                "workspacePath": folder_path,
            }),
        )
        .await
    }

    /// Lists Bot memories (`project.memory.list`).
    pub async fn project_memory_list(&self, workspace_id: &str) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "project.memory.list",
                json!({ "workspaceId": workspace_id }),
            )
            .await
    }

    pub async fn bot_memory(&self, workspace_id: &str) -> Result<BotMemoryState, LocalCoreError> {
        let (list, review) = tokio::try_join!(
            self.project_memory_list(workspace_id),
            self.inner.request(
                "memory.candidates.list",
                json!({"workspaceId":workspace_id})
            )
        )?;
        let invalid = || LocalCoreError::Protocol {
            message: "Invalid memory response".into(),
        };
        let policy = &list["policy"];
        if list["ok"] != true {
            return Err(invalid());
        }
        let mut state = BotMemoryState {
            settings_revision: policy["settingsRevision"]
                .as_str()
                .ok_or_else(invalid)?
                .into(),
            profile_revision: policy["profileRevision"]
                .as_str()
                .ok_or_else(invalid)?
                .into(),
            global_memory_enabled: policy["globalEnabled"].as_bool().ok_or_else(invalid)?,
            project_memory_enabled: policy["projectEnabled"].as_bool().ok_or_else(invalid)?,
            ..Default::default()
        };
        for item in list["items"].as_array().ok_or_else(invalid)? {
            state.items.push(BotMemoryEntry {
                id: item["id"].as_str().ok_or_else(invalid)?.into(),
                title: if item["scope"] == "global" {
                    "全局记忆"
                } else {
                    "项目记忆"
                }
                .into(),
                excerpt: item["text"].as_str().ok_or_else(invalid)?.into(),
                updated_at: item["updatedAt"].as_str().unwrap_or_default().into(),
                pinned: item["pinned"].as_bool().unwrap_or_default(),
                source_file: if item["pinned"] == true {
                    "已置顶"
                } else {
                    "已保存"
                }
                .into(),
            });
        }
        if let Some(rows) = review["candidates"].as_array() {
            for row in rows {
                state.candidates.push(BotMemoryCandidate {
                    candidate_id: row["id"].as_str().ok_or_else(invalid)?.into(),
                    revision: row["revision"].as_u64().ok_or_else(invalid)?,
                    topic: "记忆建议".into(),
                    summary: row["text"].as_str().ok_or_else(invalid)?.into(),
                    confidence_label: "待确认".into(),
                });
            }
        } else if policy["useMemory"] == true {
            return Err(invalid());
        }
        Ok(state)
    }

    /// Updates Bot global/project memory switches (`project.memory.setSwitches`).
    pub async fn project_memory_set_switches(
        &self,
        workspace_id: &str,
        global_enabled: bool,
        project_enabled: bool,
        memory: &BotMemoryState,
    ) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "project.memory.setSwitches",
                json!({
                    "workspaceId": workspace_id,
                    "patch":{"globalEnabled":global_enabled,"projectEnabled":project_enabled},
                    "expected":{"settingsRevision":memory.settings_revision,"profileRevision":memory.profile_revision},
                }),
            )
            .await
    }

    /// Resolves a pending memory candidate suggestion (`memory.candidates.resolve`).
    pub async fn memory_candidate_resolve(
        &self,
        workspace_id: &str,
        candidate_id: &str,
        revision: u64,
        action: &str,
    ) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "memory.candidates.resolve",
                json!({
                    "workspaceId": workspace_id,
                    "id": candidate_id, "revision":revision, "choice":action,
                }),
            )
            .await
    }

    /// Cross-corpus Bot/Matter/Message/Memory search (`project.bot.search`).
    pub async fn project_bot_search(
        &self,
        workspace_id: &str,
        query: &str,
    ) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "project.bot.search",
                json!({ "workspaceId": workspace_id, "query": query }),
            )
            .await
    }

    pub async fn proposal_metadata(&self) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "classic.conversations.list",
                json!({"includeMessageCount":false}),
            )
            .await
    }
    pub async fn act_on_proposal(
        &self,
        proposal: &AutomationProposalItem,
        approve: bool,
    ) -> Result<Value, LocalCoreError> {
        self.inner.request("routine.proposal.act",json!({"conversationId":proposal.conversation_id,"proposalId":proposal.proposal_id,"fingerprint":proposal.fingerprint,"action":if approve{"confirm"}else{"cancel"}})).await
    }
    pub async fn toggle_routine(
        &self,
        id: &str,
        revision: u64,
        enabled: bool,
        operation: &str,
    ) -> Result<Value, LocalCoreError> {
        self.inner.request("routine.toggle",json!({"operationId":operation,"routineId":id,"expectedRevision":revision,"enabled":enabled})).await
    }
    pub async fn register_server(&self, record: &McpServerRecord) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "classic.mcp.connectAndRegister",
                json!({"serverUrl":record.endpoint_or_command,"serverName":record.name}),
            )
            .await
    }
    pub async fn finish_mcp_login(
        &self,
        server: &str,
        code: &str,
    ) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "classic.mcp.oauthFinish",
                json!({"serverId":server,"authorizationCode":code}),
            )
            .await
    }
    /// Lists routines & read-only watches (`routine.list`).
    pub async fn routines_list(&self) -> Result<Value, LocalCoreError> {
        self.inner.request("routine.list", json!({})).await
    }

    /// Reads routine scheduler runtime state (`routine.runtime_state`).
    pub async fn routines_runtime_state(&self) -> Result<Value, LocalCoreError> {
        self.inner.request("routine.runtime_state", json!({})).await
    }

    /// Creates a routine (`routine.create`).
    pub async fn routine_create(&self, payload: Value) -> Result<Value, LocalCoreError> {
        self.inner.request("routine.create", payload).await
    }

    /// Deletes a routine (`routine.delete`).
    pub async fn routine_delete(
        &self,
        routine_id: &str,
        expected_revision: u64,
        operation_id: &str,
    ) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "routine.delete",
                json!({
                    "confirmed": true,
                    "routineId": routine_id,
                    "expectedRevision": expected_revision,
                    "operationId": operation_id,
                }),
            )
            .await
    }

    /// Triggers an immediate routine run (`routine.run_now`).
    pub async fn routine_run_now(
        &self,
        routine_id: &str,
        expected_revision: u64,
        operation_id: &str,
    ) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "routine.run_now",
                json!({
                    "routineId": routine_id,
                    "expectedRevision": expected_revision,
                    "operationId": operation_id,
                }),
            )
            .await
    }

    /// Pauses or resumes the routine scheduler (`routine.set_runtime_paused`).
    pub async fn routines_set_paused(&self, paused: bool) -> Result<Value, LocalCoreError> {
        self.inner
            .request("routine.set_runtime_paused", json!({ "paused": paused }))
            .await
    }

    pub async fn uninstall_skill(
        &self,
        id: &str,
        path: Option<&str>,
    ) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "classic.skills.uninstall",
                json!({"skillId":id,"workspacePath":path}),
            )
            .await
    }
    pub async fn uninstall_server(&self, id: &str) -> Result<Value, LocalCoreError> {
        self.inner
            .request("classic.mcp.uninstall", json!({"serverId":id}))
            .await
    }
    pub async fn rebind_folder(&self, ws: &str, path: &str) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "project.bot.rebindFolder",
                json!({"workspaceId":ws,"workspacePath":path}),
            )
            .await
    }
    pub async fn domain_skills(&self, paths: &[String]) -> Result<Value, LocalCoreError> {
        self.inner
            .request("classic.skills.list", json!({"workspacePaths":paths}))
            .await
    }
    pub async fn upload_skill(
        &self,
        b64: String,
        path: Option<String>,
    ) -> Result<Value, LocalCoreError> {
        self.inner.request("classic.skills.upload_zip",json!({"zipBase64":b64,"scope":if path.is_some(){"workspace"}else{"global"},"workspacePath":path})).await
    }
    pub async fn runs(&self, id: &str) -> Result<Value, LocalCoreError> {
        self.inner
            .request("routine.runs", json!({"routineId":id,"limit":10}))
            .await
    }
    /// Lists installed Skills (`classic.skills.list`).
    pub async fn skills_list(&self) -> Result<Value, LocalCoreError> {
        self.inner.request("classic.skills.list", json!({})).await
    }

    /// Enables or disables an installed Skill (`classic.skills.enable` / `disable`).
    pub async fn skill_set_enabled(
        &self,
        skill_id: &str,
        path: Option<&str>,
        enabled: bool,
    ) -> Result<Value, LocalCoreError> {
        let method = if enabled {
            "classic.skills.enable"
        } else {
            "classic.skills.disable"
        };
        self.inner
            .request(method, json!({ "skillId": skill_id,"workspacePath":path }))
            .await
    }

    /// Queries SkillHub market (`classic.skills.skillhub_query`).
    pub async fn skills_skillhub_query(
        &self,
        query: &str,
        page: u32,
    ) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "classic.skills.skillhub_query",
                json!({ "query": query, "page": page }),
            )
            .await
    }

    /// Queries ADR 136 preserved Qoder Skill Market (`classic.skills.qoder_query`).
    pub async fn skills_qoder_query(
        &self,
        query: &str,
        page: u32,
    ) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "classic.skills.qoder_query",
                json!({ "query": query, "page": page }),
            )
            .await
    }

    /// Installs a Skill from SkillHub (`classic.skills.skillhub_install`).
    pub async fn skills_skillhub_install(
        &self,
        slug: &str,
        workspace_id: Option<&str>,
    ) -> Result<Value, LocalCoreError> {
        let parts: Vec<String> =
            serde_json::from_str(slug).map_err(|_| LocalCoreError::Protocol {
                message: "Missing skill identity".into(),
            })?;
        let [ns, name, version] = parts.as_slice() else {
            return Err(LocalCoreError::Protocol {
                message: "Incomplete skill identity".into(),
            });
        };
        let mut map = serde_json::Map::new();
        map.insert("namespace".into(), json!(ns));
        map.insert("slug".into(), json!(name));
        map.insert("version".into(), json!(version));
        if let Some(ws) = workspace_id {
            map.insert("scope".into(), json!("workspace"));
            map.insert("workspaceId".into(), json!(ws));
        }
        self.inner
            .request("classic.skills.skillhub_install", Value::Object(map))
            .await
    }

    /// Installs a Skill from ADR 136 Qoder Market (`classic.skills.qoder_install`).
    pub async fn skills_qoder_install(
        &self,
        slug: &str,
        workspace_id: Option<&str>,
    ) -> Result<Value, LocalCoreError> {
        let mut map = serde_json::Map::new();
        map.insert("skillId".to_owned(), json!(slug));
        if let Some(ws) = workspace_id
            && !ws.is_empty()
        {
            map.insert("scope".into(), json!("workspace"));
            map.insert("workspaceId".to_owned(), json!(ws));
        }
        self.inner
            .request("classic.skills.qoder_install", Value::Object(map))
            .await
    }

    /// Lists installed MCP servers (`classic.mcp.listInstalled`).
    pub async fn mcp_list_installed(&self) -> Result<Value, LocalCoreError> {
        self.inner
            .request("classic.mcp.listInstalled", json!({}))
            .await
    }

    /// Lists projected MCP tool manifests (`classic.mcp.listCapabilities`).
    pub async fn mcp_list_capabilities(&self) -> Result<Value, LocalCoreError> {
        self.inner
            .request("classic.mcp.listCapabilities", json!({}))
            .await
    }

    /// Enables or disables an MCP server (`classic.mcp.setEnabled`).
    pub async fn mcp_set_enabled(
        &self,
        server_id: &str,
        enabled: bool,
    ) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "classic.mcp.setEnabled",
                json!({ "serverId": server_id, "enabled": enabled }),
            )
            .await
    }

    /// Refreshes an MCP server manifest (`classic.mcp.refreshManifest`).
    pub async fn mcp_refresh_manifest(&self, server_id: &str) -> Result<Value, LocalCoreError> {
        self.inner
            .request(
                "classic.mcp.refreshManifest",
                json!({ "serverId": server_id }),
            )
            .await
    }

    /// Starts OAuth authorization for an MCP server (`classic.mcp.oauthStart`).
    pub async fn mcp_oauth_start(&self, server_id: &str) -> Result<Value, LocalCoreError> {
        self.inner
            .request("classic.mcp.oauthStart", json!({ "serverId": server_id }))
            .await
    }

    /// Cancels an in-flight MCP OAuth session (`classic.mcp.oauthCancel`).
    pub async fn mcp_oauth_cancel(
        &self,
        session_id: Option<&str>,
    ) -> Result<Value, LocalCoreError> {
        let params = match session_id {
            Some(id) => json!({ "sessionId": id }),
            None => json!({}),
        };
        self.inner.request("classic.mcp.oauthCancel", params).await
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
    pub async fn shutdown_if_idle(&self) -> Result<(), LocalCoreError> {
        self.inner.shutdown_if_idle().await
    }
    pub async fn shutdown(&self, shutdown_if_last: bool) -> Result<(), LocalCoreError> {
        self.inner.shutdown(shutdown_if_last).await
    }

    /// Validate the wire envelope before a partial settings projection can erase cached facts.
    async fn read_domain(&self, method: &str, params: Value) -> Result<Value, LocalCoreError> {
        let value = self.inner.request(method, params).await.inspect_err(|_| {
            tracing::warn!(method, path = "$", "Core read unavailable");
        })?;
        let (path, valid) = match method {
            "runtime.instances.list" => (
                "instances[].manifestId",
                value["instances"].as_array().is_some_and(|rows| {
                    rows.iter().any(|row| row["instanceId"] == "peer-builtin")
                        && rows
                            .iter()
                            .all(|r| r["manifestId"].is_string() && r["instanceId"].is_string())
                }) && value["revision"].is_u64(),
            ),
            "runtime.manifests.list" => (
                "manifests[].transport",
                value["manifests"].as_array().is_some_and(|rows| {
                    !rows.is_empty()
                        && rows
                            .iter()
                            .all(|r| r["transport"].is_string() && r["id"].is_string())
                }),
            ),
            "runtime.pool.status" => (
                "slots[].state",
                value["slots"].as_array().is_some_and(|rows| {
                    rows.iter()
                        .all(|r| matches!(r["state"].as_str(), Some("busy" | "idle")))
                }),
            ),
            "runtime.instances.probe" => ("probes", value["probes"].is_array()),
            "model_routing.get" => ("routing.roles", value["routing"]["roles"].is_object()),
            "classic.usage.stats" => (
                "totals.totalTokens",
                value["totals"]["totalTokens"].is_number(),
            ),
            "classic.usage.daily" => ("days", value["days"].is_array()),
            "usage.snapshot" => ("l1", value["l1"].is_object()),
            "sandbox.status" => ("probe", value["probe"].is_object()),
            "sandbox.hooks.list" => ("layers", value["layers"].is_array()),
            "vault.rules.list" => ("items", value["items"].is_array()),
            "vault.global_rules.get" => ("content", value["content"].is_string()),
            "computerUse.policy.get" => ("policy.enabled", value["policy"]["enabled"].is_boolean()),
            "remoteAccess.status" => ("enabled", value["enabled"].is_boolean()),
            "remoteAccess.listDevices" => ("devices", value["devices"].is_array()),
            "classic.llm.providers.groups"
            | "classic.llm.providers.list"
            | "classic.llm.catalog" => (
                "$",
                value.is_array()
                    || value["items"].is_array()
                    || value["models"].is_array()
                    || value["providers"].is_array(),
            ),
            _ => ("$", value.is_object()),
        };
        if !valid {
            tracing::warn!(method, path, "invalid Core response");
            return Err(LocalCoreError::Protocol {
                message: format!("invalid {method} response at {path}"),
            });
        }
        Ok(value)
    }

    async fn call_typed<T: DeserializeOwned>(
        &self,
        method: &str,
        params: Value,
    ) -> Result<T, LocalCoreError> {
        let value = self.inner.request(method, params).await?;
        serde_path_to_error::deserialize(value).map_err(|err| {
            tracing::warn!(method, path = %err.path(), "invalid Core response");
            LocalCoreError::Protocol {
                message: format!("failed decoding '{method}' at {}", err.path()),
            }
        })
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
        .with_expected_version(env!("CARGO_PKG_VERSION"))
        // Canonical desktop client identity recognized by `peer-core-rpc` for local-host
        // desktop capabilities (`computerUse.*`, `remoteAccess.*`), while the reverse host
        // surface continues identifying itself as `NSH_HOST_SURFACE` ("peer-desktop-nsh").
        .with_client_info("peer-desktop", env!("CARGO_PKG_VERSION"))
        .with_reverse_host(host_handler);

    if let Ok(bin) = std::env::var("PEER_CORE_BINARY_PATH") {
        let trimmed = bin.trim();
        if !trimmed.is_empty() {
            cfg = cfg.with_binary_path(PathBuf::from(trimmed));
        }
    }

    cfg
}

pub(crate) const READ_INPUT_IMAGE: &str = "project.bot.read_input_image";

pub(crate) const CONVERSATION_CHANGED: &str = "project.bot.conversationChanged";

pub(crate) const BOT_CHANGED: &str = "project.bot.changed";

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
            let mut line = String::new();
            let mut branches = [
                json!({"ok":true, "current":"main", "candidates":[{"name":"main"},{"name":"old"}]}),
                json!({"ok":true, "current":"new", "candidates":[{"name":"main"},{"name":"new"}]}),
                json!({"ok":false, "code":"git_unavailable"}),
                json!({"ok":true, "current":"main", "candidates":[{"name":"main"}]}),
            ]
            .into_iter();
            loop {
                line.clear();
                let n = reader.read_line(&mut line).await.expect("read");
                if n == 0 {
                    break;
                }
                let msg: Value = serde_json::from_str(&line).expect("json");
                let id = msg["id"].clone();
                let method = msg["method"].as_str().unwrap_or("");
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
                    "runtime.install" => {
                        assert_eq!(
                            msg["params"],
                            json!({"manifestId":"claude_code","operationId":"install-example"})
                        );
                        send_frame(&mut server_write,&json!({"jsonrpc":"2.0","method":"runtime.install.progress","params":{"operationId":"install-example","manifestId":"claude_code","phase":"downloading","percent":31}})).await;
                        json!({"ok":true,"manifestId":"claude_code","installedVersion":"1.2.3","binaryPath":"/fixture/claude"})
                    }
                    "project.git.branches" => {
                        assert_eq!(
                            msg["params"],
                            json!({"workspaceId":"ws-alpha","repoKey":"."})
                        );
                        branches.next().expect("one request per open")
                    }
                    "core.ping" => json!({
                        "ok": true,
                        "hostProbe": { "ok": true, "surface": NSH_HOST_SURFACE }
                    }),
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
                        "revision": 1
                    }),
                    "project.profile.readAvatar" => json!({
                        "ok": true,
                        "dataUrl": "data:image/png;base64,AAAA"
                    }),
                    "workspace.list" => json!([
                        { "id": "ws-alpha", "path": "/tmp/ws-alpha", "name": "Alpha" }
                    ]),
                    "project.bot.readProjectionV1" => json!({
                        "schemaVersion": 1,
                        "logicalConversationId": "conv-alpha",
                        "archivedTotal": 2,
                        "items": [
                            {
                                "matterId": "m-1",
                                "number": 1,
                                "display": { "zh": "校验 Frost v2 主题对比度", "en": "Verify Frost v2 contrast" },
                                "presentation": {
                                    "phase": "running",
                                    "tone": "active",
                                    "badgeLabel": { "zh": "执行中", "en": "Running" },
                                    "durationMs": 42000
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

        let bridge = crate::state::RuntimeBridge::new_isolated();
        bridge.attach_reader(&rpc);
        let mut events = rpc.subscribe_events();
        let receipt = rpc
            .runtime_install("claude_code", "install-example", false)
            .await
            .unwrap();
        assert_eq!(receipt["binaryPath"], "/fixture/claude");
        let progress = tokio::time::timeout(std::time::Duration::from_secs(2), events.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(
            matches!(progress,peer_core_rpc::LocalCoreEvent::Notification{method,params} if method=="runtime.install.progress" && params["percent"]==31)
        );
        let open = || {
            let mut initial = GitOverviewState::default();
            initial.repos.push(GitRepoSummary {
                repo_key: ".".into(),
                ..Default::default()
            });
            initial.candidate_branches = vec!["stale".into()];
            bridge.git_menu("ws-alpha".into(), initial)
        };
        let first = open().await.unwrap();
        assert_eq!(first.candidate_branches, ["main", "old"]);
        assert_eq!(first.active_base_ref(), "main");
        let second = open().await.unwrap();
        assert_eq!(second.candidate_branches, ["main", "new"]);
        assert_eq!(second.active_base_ref(), "new");
        assert!(open().await.is_none());
        assert_eq!(open().await.unwrap().candidate_branches, ["main"]);

        let ping = rpc.ping(true).await.expect("ping");
        assert!(ping.ok);
        assert_eq!(
            ping.host_probe.and_then(|p| p.surface).as_deref(),
            Some(NSH_HOST_SURFACE)
        );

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
        assert_eq!(snap.workspaces.len(), 1);

        let avatar = rpc.read_avatar("ws-alpha").await.expect("read_avatar");
        assert!(avatar.ok);
        assert_eq!(
            avatar.data_url.as_deref(),
            Some("data:image/png;base64,AAAA")
        );

        let proj = rpc
            .read_projection_v1(&ReadProjectionRequest {
                workspace_id: "ws-alpha".to_owned(),
                bot_id: "bot-alpha".to_owned(),
                logical_conversation_id: "conv-alpha".to_owned(),
                locale: "zh-CN".to_owned(),
                limit: 20,
            })
            .await
            .expect("projection");
        assert_eq!(proj.schema_version, 1);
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
          s.automations.proposals=automations::active_proposals(&json!([{"id":"c1","automationCreateContext":{"activeProposal":{"proposalId":"p1","conversationId":"c1","fingerprint":"fp","status":"proposed","definition":{"name":"Daily","prompt":"test","workspacePath":"/tmp","schedule":{"timezone":"UTC"}}}}}]));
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
        assert_eq!(stop["stopped"], true);

        rpc.shutdown(false).await.expect("shutdown");
        let _ = server.await;
    }
}

//! A project runner owns the turn and its model loop. This executor owns only
//! the tool journal, permission decisions and native effect lifetime.
use super::*;
use crate::turn_loop::ToolStep;
use peer_protocol::project_matter::WorkerCheckoutFailure;

mod worker_checkout;

pub struct DirectTurnOptions<'a> {
    pub workspace_id: &'a str,
    pub workspace: &'a Path,
    pub conversation_id: &'a str,
    pub turn_id: &'a str,
    pub host_epoch: &'a str,
    pub holds_lease: &'a (dyn Fn() -> bool + Send + Sync),
    /// The project host's currently admitted capability IDs.
    pub allowlist: &'a [String],
}

#[derive(Debug)]
pub enum DirectTurnStartError {
    Host(HostError),
    WorkerCheckout(WorkerCheckoutFailure),
}

impl From<HostError> for DirectTurnStartError {
    fn from(error: HostError) -> Self {
        Self::Host(error)
    }
}

impl From<peer_store::StoreError> for DirectTurnStartError {
    fn from(error: peer_store::StoreError) -> Self {
        Self::Host(error.into())
    }
}

impl From<WorkerCheckoutFailure> for DirectTurnStartError {
    fn from(reason: WorkerCheckoutFailure) -> Self {
        Self::WorkerCheckout(reason)
    }
}

impl From<DirectTurnStartError> for HostError {
    fn from(error: DirectTurnStartError) -> Self {
        match error {
            DirectTurnStartError::Host(error) => error,
            DirectTurnStartError::WorkerCheckout(_) => Self(WorkerCheckoutFailure::CODE),
        }
    }
}

#[derive(Debug)]
pub struct DirectToolResult {
    pub tool_call_id: String,
    pub result: Value,
    pub evidence_ref: String,
    pub admitted_at: Option<std::time::Instant>,
    /// Background start is a factual receipt; the owned process remains open.
    pub background: bool,
}

pub struct DirectProjectionGuard {
    skills: Arc<peer_store::SkillCatalog>,
    credentials: crate::mcp_oauth::CredentialEpoch,
    access: ConversationAccess,
    policy_revision: u64,
}

impl DirectProjectionGuard {
    pub fn policy_revision(&self) -> u64 {
        self.policy_revision
    }

    pub fn check(&self) -> Result<(), HostError> {
        if self.access.snapshot()?.1 != self.policy_revision {
            return Err(HostError("permission_policy_changed"));
        }
        self.skills
            .check_current()
            .map_err(|_| HostError("native_skill_source_changed"))?;
        self.credentials.check().map_err(HostError)
    }
}

/// Keep this executor across tool calls in the same project turn. Finish it
/// when the runner leaves the turn so background handles can drain and settle.
pub struct DirectTurnToolExecutor<'a> {
    pub(crate) logical: bool,
    host: Host<'a>,
}

impl DirectTurnToolExecutor<'_> {
    pub(crate) fn data_home(&self) -> &Path {
        &self.host.home
    }
}

impl NativeConversationRuntime {
    pub async fn begin_direct_turn<'a>(
        &self,
        options: DirectTurnOptions<'a>,
        permission: &'a mut dyn PermissionInput,
        output: Option<&'a mut dyn ConversationOutput>,
        cancel: &CancellationToken,
    ) -> Result<DirectTurnToolExecutor<'a>, HostError> {
        self.begin_direct_turn_with_providers(options, permission, output, cancel, Vec::new())
            .await
    }

    pub async fn begin_direct_turn_with_providers<'a>(
        &self,
        options: DirectTurnOptions<'a>,
        permission: &'a mut dyn PermissionInput,
        output: Option<&'a mut dyn ConversationOutput>,
        cancel: &CancellationToken,
        extra_providers: Vec<Box<dyn CapabilityProvider>>,
    ) -> Result<DirectTurnToolExecutor<'a>, HostError> {
        self.begin_direct_turn_with_recovery(
            options,
            permission,
            output,
            cancel,
            extra_providers,
            None,
        )
        .await
    }

    pub async fn begin_direct_turn_with_recovery<'a>(
        &self,
        options: DirectTurnOptions<'a>,
        permission: &'a mut dyn PermissionInput,
        output: Option<&'a mut dyn ConversationOutput>,
        cancel: &CancellationToken,
        extra_providers: Vec<Box<dyn CapabilityProvider>>,
        recovery: Option<DirectTurnRecovery>,
    ) -> Result<DirectTurnToolExecutor<'a>, HostError> {
        self.begin_direct_turn_inner(
            options,
            permission,
            output,
            cancel,
            extra_providers,
            recovery,
        )
        .await
        .map_err(HostError::from)
    }

    pub async fn begin_external_worker_turn<'a>(
        &self,
        options: DirectTurnOptions<'a>,
        permission: &'a mut dyn PermissionInput,
        cancel: &CancellationToken,
        extra_providers: Vec<Box<dyn CapabilityProvider>>,
    ) -> Result<DirectTurnToolExecutor<'a>, DirectTurnStartError> {
        self.begin_direct_turn_inner(options, permission, None, cancel, extra_providers, None)
            .await
    }

    async fn begin_direct_turn_inner<'a>(
        &self,
        options: DirectTurnOptions<'a>,
        permission: &'a mut dyn PermissionInput,
        output: Option<&'a mut dyn ConversationOutput>,
        cancel: &CancellationToken,
        extra_providers: Vec<Box<dyn CapabilityProvider>>,
        mut recovery: Option<DirectTurnRecovery>,
    ) -> Result<DirectTurnToolExecutor<'a>, DirectTurnStartError> {
        let external_worker = self.worker_runtime.as_ref().filter(|(identity, _, _)| {
            identity.run_runtime_kind != peer_protocol::runtime_harness::RuntimeKind::Peer
        });
        let scope_mismatch = || {
            if external_worker.is_some() {
                WorkerCheckoutFailure::ScopeMismatch.into()
            } else {
                HostError("conversation_scope_changed").into()
            }
        };
        let bot = self
            .access
            .bot_principal()?
            .ok_or(HostError("access_policy_bot_required"))?;
        if bot.workspace_id != options.workspace_id || bot.home != self.home {
            return Err(scope_mismatch());
        }
        self.access.snapshot()?;
        if cancel.is_cancelled() {
            return Err(HostError("CANCELLED").into());
        }
        if !(options.holds_lease)() {
            return Err(if external_worker.is_some() {
                WorkerCheckoutFailure::LeaseChanged.into()
            } else {
                HostError("project_host_lease_changed").into()
            });
        }
        let identity = ConversationExecutionIdentity {
            conversation_id: options.conversation_id.into(),
            stream_id: options.turn_id.into(),
        };
        if !identity.valid() {
            return Err(HostError("invalid_conversation_input").into());
        }
        let invalid_workspace = || {
            if external_worker.is_some() {
                WorkerCheckoutFailure::WorktreeRootUnmanaged.into()
            } else {
                HostError("invalid_workspace").into()
            }
        };
        let workspace =
            std::fs::canonicalize(options.workspace).map_err(|_| invalid_workspace())?;
        if !workspace.is_dir() || workspace.to_str().is_none() {
            return Err(invalid_workspace());
        }
        let at = now();
        let owner = crate::recorder::local_recorder(options.host_epoch, &at)
            .await
            .ok_or(HostError("native_recorder_unavailable"))?;
        let store = ConversationStore::new(&self.home);
        let bot_meta = match peer_store::PolicyStore::new(&self.home)
            .registered_bot_metadata(options.workspace_id, &bot.conversation_id)?
        {
            Some(meta) => meta,
            None => store
                .read_metadata(&bot.conversation_id)?
                .metadata
                .ok_or(HostError("conversation_unavailable"))?,
        };
        let bot_parent = bot_meta["id"]
            .as_str()
            .ok_or(HostError("conversation_unavailable"))?;
        let (store, meta) = if let Some(session) = &self.foreground {
            if external_worker.is_some() || bot_parent != options.conversation_id {
                return Err(scope_mismatch());
            }
            session.bind(
                options.workspace_id,
                options.conversation_id,
                options.turn_id,
                &bot_meta,
            )?;
            (store.with_foreground(session.clone()), bot_meta.clone())
        } else {
            let meta = store
                .read_metadata(options.conversation_id)?
                .metadata
                .ok_or(HostError("conversation_unavailable"))?;
            (store, meta)
        };
        let bound_workspace = bot_meta["workspacePath"]
            .as_str()
            .and_then(|path| std::fs::canonicalize(path).ok());
        if bot_meta["role"] != "project_agent" || bot_meta["workspaceId"] != options.workspace_id {
            return Err(scope_mismatch());
        }
        if let Some((identity, workspace_id, matter_id)) = external_worker {
            self.verify_external_worker_checkout(
                &options,
                &workspace,
                &meta,
                &bot_meta,
                identity,
                workspace_id,
                matter_id.as_deref(),
            )?;
        } else if bound_workspace.as_ref() != Some(&workspace) {
            return Err(HostError("conversation_scope_changed").into());
        }
        let context_binding = binding(&meta)?;
        let hooks = Arc::new(peer_store::HookConfig::observe(&self.home, &workspace)?);
        let skills = Arc::new(peer_store::SkillCatalog::observe_with_overrides(
            &self.home,
            &workspace,
            &self.capability_overrides.enabled_skill_ids,
            &self.capability_overrides.disabled_skill_ids,
        )?);
        let inventory = McpRegistryStore::new(&self.home).read_with_overrides(
            &self.capability_overrides.enabled_mcp_ids,
            &self.capability_overrides.disabled_mcp_ids,
        )?;
        let credentials = crate::mcp_oauth::CredentialEpoch::open_conversation(
            &self.home,
            &identity,
            &inventory.source_revision,
        )
        .map_err(HostError)?;
        let mut providers = ProviderRegistry::with_extensions(
            &inventory,
            &json!({"recorder": owner}),
            &self.home,
            credentials.clone(),
            skills.clone(),
            crate::providers::ShellHostMode::Conversation,
        )?;
        if self.access.follows_bot() {
            providers.add_bot_providers();
        }
        let att_root =
            crate::providers::canonical_attachment_files_root(&self.home, options.workspace_id);
        if external_worker.is_some()
            && let Some(scope) = &self.delegated_write_scope
        {
            let mut confined = scope.clone();
            if let Some(root) = att_root.as_deref().filter(|root| root.is_dir()) {
                let _ = confined.allow_read_root(root);
            }
            providers.confine_writes(confined);
        } else if external_worker.is_none() {
            providers.mount_direct_reads(&self.direct_read_roots);
            providers.mount_folders(&self.selected_folders);
        }
        if let Some(root) = self
            .delegated_contract
            .as_ref()
            .and_then(|contract| contract.matter_id.as_deref())
            .and_then(|id| crate::providers::canonical_matter_root(&self.home, id))
        {
            providers.mount_matter_reads(root);
        }
        for provider in extra_providers {
            providers.register(provider);
        }
        if let Some(root) = att_root {
            providers.mount_attachment_reads(root);
        }
        let interactive_user_input =
            matches!(meta["role"].as_str(), Some("group_speaker" | "routine_run"))
                && options
                    .allowlist
                    .iter()
                    .any(|id| id == "local.interaction.request_user_input");
        if interactive_user_input {
            providers.add_ordinary_tools(RuntimeMode::Chat, true);
        }
        let projection = providers.project_direct_turn(options.allowlist, None)?;
        if recovery.as_ref().is_some_and(|proof| {
            proof.stopped.identity != identity || proof.stopped.owner.host_id == options.host_epoch
        }) {
            return Err(HostError("project_reissue_scope_changed").into());
        }
        if cancel.is_cancelled() {
            return Err(HostError("CANCELLED").into());
        }
        if !(options.holds_lease)() {
            return Err(if external_worker.is_some() {
                WorkerCheckoutFailure::LeaseChanged.into()
            } else {
                HostError("project_host_lease_changed").into()
            });
        }
        let previous = store.read_conversation_execution(options.conversation_id)?;
        let settled = previous.as_ref().filter(|run| run.permits_new_run());
        if settled.is_some() {
            resource_claims::reconcile_stopped_claims(&self.home, options.conversation_id)?;
        }
        // This worker only needs a CAS witness at admission. Keep the complete
        // execution window for first admission, restart, recovery and mixed tools.
        let same_host = settled.is_some_and(|run| {
            run.owner.pid == owner.pid
                && run.owner.boot_id == owner.boot_id
                && run.owner.pid_start == owner.pid_start
                && run.owner.host_id == owner.host_id
        });
        let browser_only = !options.allowlist.is_empty()
            && options.allowlist.iter().all(|cap| {
                peer_protocol::browser::BrowserCapability::from_id(cap).is_some_and(|browser| {
                    projection.capability(browser.names().0) == Some(cap.as_str())
                })
            });
        let mut expected = if same_host && browser_only && recovery.is_none() {
            store
                .browser_dispatch_history(options.conversation_id, None)?
                .0
        } else {
            store.read_execution_history(options.conversation_id)?
        };
        use crate::sandbox_runtime::{Action, HookPhase, LifecycleIdentity, RuntimeSandboxFacade};
        RuntimeSandboxFacade::check_hook(
            &self.home,
            LifecycleIdentity {
                run: options.conversation_id,
                attempt: options.turn_id,
                lease: options.host_epoch,
                effect: options.turn_id,
            },
            HookPhase::PreDispatch,
            crate::sandbox_runtime::digest(workspace.as_os_str().as_encoded_bytes()),
            Action::Dispatch,
            cancel,
        )
        .map_err(HostError)?;
        if !(options.holds_lease)() {
            return Err(if external_worker.is_some() {
                WorkerCheckoutFailure::LeaseChanged.into()
            } else {
                HostError("project_host_lease_changed").into()
            });
        }
        let attempt = self
            .live
            .begin(&identity)
            .map_err(|_| HostError("native_execution_owner_unavailable"))?;
        let intent = NewConversationExecution {
            stream_id: options.turn_id,
            engine: "peer-native",
            owner: &owner,
            attribution: &json!({"id": options.turn_id, "streamId": options.turn_id,
                "at": at, "role": meta["role"], "workspaceId": options.workspace_id}),
            selected_model: None,
            at: &at,
        };
        let claimed = if external_worker.is_some() {
            let verified_parent = meta["parentConversationId"]
                .as_str()
                .ok_or(WorkerCheckoutFailure::ParentConversationMissing)?;
            store.claim_worker_tool_execution(
                &expected,
                &intent,
                options.workspace_id,
                verified_parent,
            )
        } else {
            store.claim_project_turn_execution(
                &expected,
                &intent,
                options.workspace_id,
                bot_parent,
                recovery.as_ref().map(|proof| &proof.stopped),
            )
        };
        let (run, publication) = match claimed {
            Ok(claimed) => claimed,
            Err(error) => {
                let _ = self.live.close_admission(&identity);
                attempt.finish();
                let _ = self.live.forget_ended(&identity);
                let original = error.error();
                if let Some(cleanup) = error.into_cleanup() {
                    cleanup.close_unstarted(&store, &now())?;
                }
                return Err(
                    if external_worker.is_some() && original == peer_store::StoreError::OutOfScope {
                        WorkerCheckoutFailure::ScopeMismatch.into()
                    } else {
                        original.into()
                    },
                );
            }
        };
        publication.advance_execution(&mut expected)?;
        let owned = attempt.cancellation();
        Ok(DirectTurnToolExecutor {
            logical: self.foreground.is_some(),
            host: Host {
                home: self.home.clone(),
                store,
                run,
                identity,
                workspace,
                mode: RuntimeMode::ProjectAgent,
                effort: String::new(),
                model: None,
                permission: Some(permission),
                output,
                access: self.access.clone(),
                live: self.live.clone(),
                attempt: Some(attempt),
                owned,
                external: cancel.clone(),
                expected,
                binding: context_binding,
                instructions: ProjectInstructions::default(),
                servers: Vec::new(),
                registry: inventory.source_revision,
                skills,
                hooks,
                credentials,
                providers,
                projection,
                allowlist: Some(options.allowlist.to_vec()),
                pipeline: None,
                usage: RuntimeUsageAccounting::default(),
                system: None,
                turns: 0,
                request_admitted: false,
                retry_preview_blocked: false,
                retry_preview_dirty: false,
                background_shells: BTreeMap::new(),
                completed_shells: BTreeMap::new(),
                foreground_authority: None,
                cognition_source: None,
                interactive_user_input,
                surface: ExecutionSurface::DirectTurn,
                delegated_contract: external_worker.and(self.delegated_contract.clone()),
                working_plan_prefix: None,
                completion_guard_used: false,
                pending_guard_input: None,
                delegated_memory: None,
                delegated_action_gate: external_worker.and(self.delegated_action_gate.clone()),
                delegated_inputs: None,
                delegated_input_seq: 0,
                workspace_image_resolver: None,
                workspace_file_resolver: None,
                worker: None,
                explorer_requests: BTreeSet::new(),
                runner: None,
                prepared_assistant: None,
                goal_hooks: None,
                runtime_reminders: Vec::new(),
                context_attachments: Vec::new(),
                context_extensions: Vec::new(),
                automation_policy: None,
                claims: Default::default(),
                browser_dialog: None,
                direct_result: None,
                browser_dispatch: false,
                project_lease: Some(options.holds_lease),
                direct_call_id: None,
                direct_admitted_at: None,
                direct_writes_closed: false,
                direct_reissue: recovery.take(),
                direct_remote: false,
                direct_global: false,
                file_instruction: None,
                direct_background: false,
            },
        })
    }
}

impl DirectTurnToolExecutor<'_> {
    pub(crate) fn codex_checkout(
        &self,
        identity: &peer_protocol::runtime_harness::RuntimeFrozenIdentity,
        primary: Option<&Path>,
    ) -> Result<crate::harness::WorkerCheckout, &'static str> {
        self.host.codex_checkout(identity, primary)
    }
    pub fn reserve_external_worker(&mut self) -> Result<(), HostError> {
        if !self.host.managed_worker() {
            return Err(HostError("runtime_checkout_unverified"));
        }
        self.host.reserve_worker_checkout()
    }

    /// Once handed to an external transport, a dropped executor cannot prove
    /// whether work started. Normal completion still releases via finish().
    pub fn retain_worker_checkout_on_drop(&mut self) {
        self.host.retain_worker_checkout_on_drop();
    }

    pub fn projection(&self) -> &RuntimeProjection {
        &self.host.projection
    }

    /// Bound by the local project runner from the current, single owner
    /// input before the first model call. Never derived from tool arguments.
    pub fn bind_file_instruction(&mut self, input_id: &str, text: &str) {
        if self.host.file_instruction.is_none() && !input_id.is_empty() && text.len() <= 8192 {
            self.host.file_instruction = Some((input_id.into(), text.trim().into()));
        }
    }

    pub fn require_global_local_approval(&mut self) {
        self.host.direct_global = true;
    }

    pub fn require_background_approval(&mut self) {
        self.host.providers.mount_folders(&[]);
        self.host.direct_background = true;
    }

    pub fn restrict_remote(&mut self) {
        self.host.providers.mount_folders(&[]);
        self.host.direct_remote = true;
        self.host.direct_writes_closed = true;
    }

    pub fn projection_guard(&self) -> Result<DirectProjectionGuard, HostError> {
        Ok(DirectProjectionGuard {
            skills: self.host.skills.clone(),
            credentials: self.host.credentials.clone(),
            access: self.host.access.clone(),
            policy_revision: self.host.access.snapshot()?.1,
        })
    }

    pub async fn close_writes_for_handoff(&mut self) -> Result<(), HostError> {
        self.host.authority()?;
        self.host.expected = self
            .host
            .store
            .read_execution_history(&self.host.identity.conversation_id)?;
        self.host.reap_background_shells(true).await?;
        if !self.host.background_shells.is_empty() {
            return Err(HostError("project_handoff_active_process"));
        }
        self.host.direct_writes_closed = true;
        Ok(())
    }

    pub async fn reject(
        &mut self,
        call_id: String,
        tool: &str,
        code: &'static str,
    ) -> Result<DirectToolResult, HostError> {
        self.host.authority()?;
        self.host.expected = self
            .host
            .store
            .read_execution_history(&self.host.identity.conversation_id)?;
        self.host.direct_call_id = Some(call_id);
        self.host.direct_result = None;
        self.host.direct_admitted_at = None;
        let result = self.host.reject_direct_tool(tool, code).await;
        self.host.direct_call_id = None;
        result?;
        self.host
            .direct_result
            .take()
            .ok_or(HostError("evidence_invalid"))
    }

    pub fn reproject(
        &mut self,
        allowlist: &[String],
        mounted_aliases: Option<&[String]>,
    ) -> Result<(), HostError> {
        self.host.authority()?;
        self.host.projection = self
            .host
            .providers
            .project_direct_turn(allowlist, mounted_aliases)?;
        Ok(())
    }

    pub async fn execute_with_id(
        &mut self,
        call_id: String,
        call: ModelToolCall,
    ) -> Result<DirectToolResult, HostError> {
        self.execute_with_id_for(call_id, call, false).await
    }

    pub(crate) async fn execute_control_with_id(
        &mut self,
        call_id: String,
        call: ModelToolCall,
    ) -> Result<DirectToolResult, HostError> {
        let outcome = self.execute_with_id_for(call_id.clone(), call, true).await;
        if matches!(
            outcome,
            Err(HostError(crate::sandbox_runtime::POST_HOOK_BLOCKED))
        ) && let Some(result) = self.host.direct_result.take()
            && result.tool_call_id == call_id
            && result.result["evidence"]["postHook"]["decision"] == "deny"
        {
            // The effect is settled. Return its withheld-result receipt so the
            // broker can explain the policy decision without the original output.
            return Ok(result);
        }
        outcome
    }

    async fn execute_with_id_for(
        &mut self,
        call_id: String,
        call: ModelToolCall,
        retain_live_output: bool,
    ) -> Result<DirectToolResult, HostError> {
        self.host.direct_call_id = Some(call_id);
        let result = self.execute_for(call, retain_live_output).await;
        self.host.direct_call_id = None;
        self.host.direct_reissue = None;
        result
    }

    pub async fn execute(&mut self, call: ModelToolCall) -> Result<DirectToolResult, HostError> {
        self.execute_for(call, false).await
    }

    async fn execute_for(
        &mut self,
        call: ModelToolCall,
        retain_live_output: bool,
    ) -> Result<DirectToolResult, HostError> {
        self.host.authority()?;
        let resolving_dialog = self.host.browser_dialog.is_some();
        if let Some(pending) = &self.host.browser_dialog {
            let actual_origin = call.arguments["origin"]
                .as_str()
                .and_then(|s| reqwest::Url::parse(s).ok())
                .map(|u| u.origin().ascii_serialization());
            if pending.completion.is_finished()
                || self.host.validate_pending_browser_grant().is_err()
            {
                return self
                    .host
                    .finish_browser_dialog(false)
                    .await
                    .and(Err(HostError("execution_outcome_unknown")));
            }
            if self.host.projection.capability(&call.name) != Some("local.browser.dialog")
                || call.arguments["dialogId"] != pending.notice.dialog_id
                || call.arguments["profileId"] != pending.profile
                || call.arguments["targetKey"].as_str().unwrap_or("page") != pending.target_key
                || actual_origin.as_deref() != Some(pending.notice.origin.as_str())
            {
                let id = self
                    .host
                    .direct_call_id
                    .take()
                    .unwrap_or_else(|| format!("call-{}", uuid::Uuid::new_v4()));
                return Ok(DirectToolResult {
                    tool_call_id: id.clone(),
                    evidence_ref: String::new(),
                    admitted_at: None,
                    background: false,
                    result: json!({"status":"denied","toolCallId":id,"error":{"code":"browser_dialog_required"},
                        "evidence":{"dispatchOutcome":"not_dispatched"},"output":{}}),
                });
            }
        }
        let browser = self
            .host
            .projection
            .capability(&call.name)
            .and_then(peer_protocol::browser::BrowserCapability::from_id)
            .is_some();
        let id = &self.host.identity.conversation_id;
        self.host.expected = if browser {
            self.host.store.browser_dispatch_history(id, None)?.0
        } else {
            self.host.store.read_execution_history(id)?
        };
        self.host.direct_result = None;
        self.host.browser_dispatch = browser;
        let outcome = self.host.tool(call, retain_live_output).await;
        self.host.browser_dispatch = false;
        let call = match outcome {
            Ok(
                ToolStep::Continue(call)
                | ToolStep::Settled(call, _)
                | ToolStep::RejectedInput(call, _),
            ) => call,
            Ok(ToolStep::RequestedUserInput) => {
                return self
                    .host
                    .direct_result
                    .take()
                    .filter(|result| result.result["output"]["control"]["terminal"] == true)
                    .ok_or(HostError("evidence_invalid"));
            }
            // A trusted project effect can commit the terminal reply within the
            // conversation. If the host closes admission on that history change,
            // return the already settled receipt without opening admission again.
            Err(HostError("CANCELLED"))
                if self.host.direct_result.as_ref().is_some_and(|result| {
                    result.result["output"]["control"]["terminal"] == true
                }) =>
            {
                return self
                    .host
                    .direct_result
                    .take()
                    .ok_or(HostError("evidence_invalid"));
            }
            Err(error) => return Err(error),
            _ => return Err(HostError("project_turn_tool_invalid")),
        };
        let result = self
            .host
            .direct_result
            .take()
            .filter(|r| r.tool_call_id == call)
            .ok_or(HostError("evidence_invalid"))?;
        if resolving_dialog {
            if result.result["status"] == "success" {
                self.host.finish_browser_dialog(true).await?;
            } else if self
                .host
                .browser_dialog
                .as_ref()
                .is_some_and(|p| p.completion.is_finished())
            {
                self.host.finish_browser_dialog(false).await?;
                return Err(HostError("execution_outcome_unknown"));
            }
        }
        Ok(result)
    }

    pub async fn finish(self) -> Result<(), HostError> {
        self.finish_checked(false).await
    }

    pub async fn finish_worker(self) -> Result<(), HostError> {
        self.finish_checked(true).await
    }

    async fn finish_checked(mut self, worker: bool) -> Result<(), HostError> {
        if self.host.browser_dialog.is_some() {
            self.host.owned.cancel();
            let _ = self.host.finish_browser_dialog(false).await;
            let _ = self.host.finish().await;
            return Err(HostError("execution_outcome_unknown"));
        }
        self.host.finish_execution(worker).await?;
        Ok(())
    }
}

impl Drop for DirectTurnToolExecutor<'_> {
    fn drop(&mut self) {
        if self.host.attempt.is_some() {
            self.host.owned.cancel();
            let _ = self.host.live.close_admission(&self.host.identity);
        }
    }
}

impl Host<'_> {
    pub(super) fn remember_direct_result(
        &mut self,
        call: &str,
        result: &Value,
        evidence: Option<&str>,
        background: bool,
    ) {
        if self.surface == ExecutionSurface::DirectTurn
            && let Some(evidence_ref) = evidence
        {
            self.direct_result = Some(DirectToolResult {
                tool_call_id: call.into(),
                result: result.clone(),
                evidence_ref: evidence_ref.into(),
                admitted_at: self.direct_admitted_at,
                background,
            });
        }
    }
}

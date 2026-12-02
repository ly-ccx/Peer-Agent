//! A project runner owns the turn and its model loop. This executor owns only
//! the tool journal, permission decisions and native effect lifetime.
use super::*;
use crate::turn_loop::ToolStep;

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
pub struct DirectToolResult {
    pub tool_call_id: String,
    pub result: Value,
    pub evidence_ref: String,
    /// Background start is a factual receipt; the owned process remains open.
    pub background: bool,
}

/// Keep this executor across tool calls in the same project turn. Finish it
/// when the runner leaves the turn so background handles can drain and settle.
pub struct DirectTurnToolExecutor<'a> {
    host: Host<'a>,
}

impl NativeConversationRuntime {
    pub async fn begin_direct_turn<'a>(
        &self,
        options: DirectTurnOptions<'a>,
        permission: &'a mut dyn PermissionInput,
        output: Option<&'a mut dyn ConversationOutput>,
        cancel: &CancellationToken,
    ) -> Result<DirectTurnToolExecutor<'a>, HostError> {
        let bot = self
            .access
            .bot_principal()?
            .ok_or(HostError("access_policy_bot_required"))?;
        if bot.workspace_id != options.workspace_id || bot.home != self.home {
            return Err(HostError("conversation_scope_changed"));
        }
        self.access.snapshot()?;
        if cancel.is_cancelled() {
            return Err(HostError("CANCELLED"));
        }
        if !(options.holds_lease)() {
            return Err(HostError("project_host_lease_changed"));
        }
        let identity = ConversationExecutionIdentity {
            conversation_id: options.conversation_id.into(),
            stream_id: options.turn_id.into(),
        };
        if !identity.valid() {
            return Err(HostError("invalid_conversation_input"));
        }
        let workspace =
            std::fs::canonicalize(options.workspace).map_err(|_| HostError("invalid_workspace"))?;
        if !workspace.is_dir() || workspace.to_str().is_none() {
            return Err(HostError("invalid_workspace"));
        }
        let at = now();
        let owner = crate::recorder::local_recorder(options.host_epoch, &at)
            .await
            .ok_or(HostError("native_recorder_unavailable"))?;
        let store = ConversationStore::new(&self.home);
        let meta = store
            .read_metadata(options.conversation_id)?
            .metadata
            .ok_or(HostError("conversation_unavailable"))?;
        let bot_meta = store
            .read_metadata(&bot.conversation_id)?
            .metadata
            .ok_or(HostError("conversation_unavailable"))?;
        let bound_workspace = bot_meta["workspacePath"]
            .as_str()
            .and_then(|path| std::fs::canonicalize(path).ok());
        if bound_workspace.as_ref() != Some(&workspace)
            || bot_meta["role"] != "project_agent"
            || bot_meta["workspaceId"] != options.workspace_id
        {
            return Err(HostError("conversation_scope_changed"));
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
        let providers = ProviderRegistry::with_extensions(
            &inventory,
            &json!({"recorder": owner}),
            &self.home,
            credentials.clone(),
            skills.clone(),
            crate::providers::ShellHostMode::Conversation,
        )?;
        let projection = providers.project_for_mode(RuntimeMode::Chat, Some(options.allowlist))?;
        if cancel.is_cancelled() {
            return Err(HostError("CANCELLED"));
        }
        if !(options.holds_lease)() {
            return Err(HostError("project_host_lease_changed"));
        }
        if store
            .read_conversation_execution(options.conversation_id)?
            .is_some_and(|run| run.permits_new_run())
        {
            resource_claims::reconcile_stopped_claims(&self.home, options.conversation_id)?;
        }
        let mut expected = store.read_execution_history(options.conversation_id)?;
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
        let (run, publication) = match store.claim_project_turn_execution(
            &expected,
            &intent,
            options.workspace_id,
            &bot.conversation_id,
        ) {
            Ok(claimed) => claimed,
            Err(error) => {
                let _ = self.live.close_admission(&identity);
                attempt.finish();
                let _ = self.live.forget_ended(&identity);
                let original = error.error();
                if let Some(cleanup) = error.into_cleanup() {
                    cleanup.close_unstarted(&store, &now())?;
                }
                return Err(original.into());
            }
        };
        expected.source_revision = publication
            .advance(
                options.conversation_id,
                expected.history.content_revision,
                &expected.source_revision,
            )?
            .into();
        let owned = attempt.cancellation();
        Ok(DirectTurnToolExecutor {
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
                interactive_user_input: false,
                surface: ExecutionSurface::DirectTurn,
                delegated_contract: None,
                working_plan_prefix: None,
                completion_guard_used: false,
                pending_guard_input: None,
                delegated_action_gate: None,
                delegated_inputs: None,
                delegated_input_seq: 0,
                workspace_image_resolver: None,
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
                direct_result: None,
                project_lease: Some(options.holds_lease),
            },
        })
    }
}

impl DirectTurnToolExecutor<'_> {
    pub fn projection(&self) -> &RuntimeProjection {
        &self.host.projection
    }

    pub async fn execute(&mut self, call: ModelToolCall) -> Result<DirectToolResult, HostError> {
        self.host.direct_result = None;
        let call = match self.host.tool(call).await? {
            ToolStep::Continue(call) | ToolStep::RejectedInput(call, _) => call,
            _ => return Err(HostError("project_turn_tool_invalid")),
        };
        self.host
            .direct_result
            .take()
            .filter(|result| result.tool_call_id == call)
            .ok_or(HostError("evidence_invalid"))
    }

    pub async fn finish(mut self) -> Result<(), HostError> {
        self.host.finish().await?;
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
                background,
            });
        }
    }
}

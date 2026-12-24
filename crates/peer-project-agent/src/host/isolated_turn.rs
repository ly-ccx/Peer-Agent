use super::*;

impl NativeProjectHost {
    pub async fn run_isolated_bot_turn(
        &self,
        turn: IsolatedBotTurn<'_>,
        model: &NativeModel,
        cancel: &CancellationToken,
    ) -> Result<AgentTurnOutcome, ProjectError> {
        self.run_isolated_episode(turn, Some(model), None, cancel)
            .await
    }
    pub(super) async fn run_isolated_episode(
        &self,
        turn: IsolatedBotTurn<'_>,
        model: Option<&NativeModel>,
        external: Option<&DirectRuntimeSelection>,
        cancel: &CancellationToken,
    ) -> Result<AgentTurnOutcome, ProjectError> {
        let workspace = turn.workspace_id;
        let conversation = turn.conversation_id;
        let profile = self
            .profiles
            .read(workspace)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        if profile.is_global() && !crate::global_bot_preferences(&self.data_home)?.visible {
            return Err(ProjectError::code("BOT_NOT_BOUND"));
        }
        if self.workspace_busy(workspace) || self.inputs.has_pending(workspace) {
            return Err(ProjectError::code("BOT_TURN_IN_FLIGHT"));
        }
        if matches!(self.ensure_lease(workspace)?, LeaseStatus::HeldByOther(_)) {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        if !self
            .recovery
            .is_ready(workspace, self.holds_lease(workspace))
        {
            Box::pin(self.recover_workspace_barrier(workspace, cancel)).await?;
        }
        let _admitted = self
            .admit_conversation(
                workspace,
                conversation,
                profile.is_global().then_some(workspace),
            )?
            .ok_or_else(|| ProjectError::code("BOT_TURN_IN_FLIGHT"))?;
        let registered = self
            .registry
            .get(workspace)?
            .ok_or_else(|| ProjectError::code("WORKSPACE_NOT_FOUND"))?;
        let at = now_iso();
        use peer_protocol::memory::MemorySourceOrigin;
        let (role, origin) = if let Some((origin, _)) = &turn.context.bus_origin {
            ("bus_delivery", *origin)
        } else if turn.context.background {
            ("routine_run", MemorySourceOrigin::DaemonRoutine)
        } else {
            ("group_speaker", MemorySourceOrigin::GroupChat)
        };
        self.conversations.create_project_conversation(
            &NewProjectConversation {
                id: Some(conversation),
                title: &profile.display_name,
                workspace_id: workspace,
                workspace_path: Some(&registered.path),
                role,
                parent_conversation_id: Some(&self.logical_main(&profile)?),
                mode: "project_agent",
                created_at: &at,
            },
            None,
            None,
        )?;
        if let Some(selection) = external {
            return Box::pin(self.external_group_speaker(&profile, turn, selection, cancel)).await;
        }
        let model = model.ok_or_else(|| ProjectError::code("MODEL_UNAVAILABLE"))?;
        let input: ProjectInput = serde_json::from_value(json!({
            "inputId":turn.input_id,"workspaceId":workspace,"surface":role, "memorySourceOrigin":origin,
            "text":turn.text,"createdAt":at,"attachments":turn.attachments,
        }))
        .map_err(|_| ProjectError::code("INVALID_INPUT"))?;
        self.conversations.append_message_idempotent(
            conversation,
            &json!({
                "id": crate::input_message_id(turn.input_id)?, "role":"user","kind":"user_input",
                "content":turn.text,"memorySourceOrigin":origin,"createdAt":at,"attachments":input.attachments,
            }),
            &at,
            None,
        )?;
        let path = Path::new(&registered.path);
        let writer = turn.context.bus_origin.as_ref().and_then(|_| {
            let fg = foreground::Foreground::open(self, &profile).ok()?;
            let state = fg.kernel.workspace_writer_state(workspace).ok()??;
            (state.owner == self.host_id()).then_some(state.generation)
        });
        let result = Box::pin(self.runner.run_turn_with_verifier(
            &RunTurnOptions {
                workspace_id: workspace,
                workspace_path: path,
                conversation_id: conversation,
                kind: "user",
                user_inputs: std::slice::from_ref(&input),
                wake_events: &[],
                worker_model_selection: Value::Null,
                holds_lease: true,
                manual_trial: !turn.context.background,
            },
            model,
            None,
            TurnAdmission {
                isolated: Some(&turn.context),
                ..Default::default()
            },
            cancel,
        ))
        .await;
        if turn.context.bus_origin.is_some()
            && let Ok(out) = &result
            && (matches!(&out.end, TurnEndKind::QuietSettled { .. })
                || matches!(&out.end,TurnEndKind::ReplyCommitted{message_id} if crate::runner::non_chat_delivery(message_id)))
        {
            // The private delivery is already committed. Losing its display
            // reference must never cause the mailbox to dispatch again.
            let indexed = writer.and_then(|generation| {
                let mut fg = foreground::Foreground::open(self, &profile).ok()?;
                let f = peer_store::matter::v10::Fence {
                    workspace,
                    owner: self.host_id(),
                    generation,
                    now: chrono::Utc::now().timestamp_millis(),
                };
                fg.kernel
                    .index_bus_quiet(
                        f,
                        &fg.bot,
                        &fg.logical,
                        conversation,
                        &out.turn_id,
                        &turn.context.bus_delivery_ids,
                    )
                    .ok()
            });
            if indexed.is_none() {
                eprintln!("BACKGROUND_WRITE_FAILED store=quiet_turn phase=bus_index");
            }
        }
        result
    }
}

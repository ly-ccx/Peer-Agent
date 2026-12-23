//! One frozen member selection per baton. External speakers receive only
//! public context through a tool-free episode with a fresh cwd and session.
use super::*;
use peer_protocol::{runtime_harness::RuntimeKind, runtime_manifest::RuntimeAuthMode};
use peer_runtime::harness::task::{IsolatedRequest, TaskFailure};
pub struct GroupSpeaker {
    workspace: String,
    selection: DirectRuntimeSelection,
}
impl GroupSpeaker {
    pub fn native(&self) -> bool {
        self.selection.binding.kind == RuntimeKind::Peer
    }
}
fn unavailable() -> ProjectError {
    ProjectError::code("GROUP_SPEAKER_UNAVAILABLE")
}
impl NativeProjectHost {
    pub fn group_speaker(&self, w: &str) -> Result<GroupSpeaker, ProjectError> {
        let profile = self
            .profiles
            .read_strict(w)?
            .filter(BotProfile::is_active)
            .ok_or_else(unavailable)?;
        let selection = self
            .resolve_conversation_runtime_selection(w, &self.logical_main(&profile)?)
            .map_err(|_| unavailable())?;
        Ok(GroupSpeaker {
            workspace: w.into(),
            selection,
        })
    }
    pub async fn run_group_speaker(
        &self,
        speaker: &GroupSpeaker,
        turn: IsolatedBotTurn<'_>,
        model: Option<&NativeModel>,
        cancel: &CancellationToken,
    ) -> Result<AgentTurnOutcome, ProjectError> {
        if speaker.workspace != turn.workspace_id
            || turn.context.group_origin.is_none()
            || turn.context.bus_origin.is_some()
            || speaker.native() != model.is_some()
        {
            return Err(unavailable());
        }
        if !speaker.native() && (turn.context.background || !turn.attachments.is_empty()) {
            return Err(unavailable());
        }
        self.run_isolated_episode(
            turn,
            model,
            (!speaker.native()).then_some(&speaker.selection),
            cancel,
        )
        .await
    }
    pub(super) async fn external_group_speaker(
        &self,
        profile: &BotProfile,
        turn: IsolatedBotTurn<'_>,
        selection: &DirectRuntimeSelection,
        cancel: &CancellationToken,
    ) -> Result<AgentTurnOutcome, ProjectError> {
        let w = turn.workspace_id;
        let conversation = turn.conversation_id;
        let epoch = self.lease_epoch(w).ok_or_else(unavailable)?;
        let policy = crate::verifier::delegated_access(self.data_home(), w)?;
        let expected = policy.snapshot().map_err(|_| unavailable())?;
        let authority = || {
            self.holds_lease_generation(w, &epoch)
                && policy.snapshot().is_ok_and(|p| p == expected)
                && self
                    .profiles
                    .read(w)
                    .is_some_and(|p| p.is_active() && p.registration_id == profile.registration_id)
        };
        let model =
            if selection.instance.instance.settings.auth_mode == RuntimeAuthMode::PeerGateway {
                Some(
                    self.resolve_bot_model_selection(
                        w,
                        "project_agent",
                        None,
                        selection.binding.model.as_deref(),
                        None,
                        false,
                    )
                    .map_err(|_| unavailable())?
                    .selection,
                )
            } else {
                None
            };
        let prompt = crate::system_context::group_episode(
            turn.context
                .public_history
                .as_ref()
                .ok_or_else(unavailable)?,
            turn.text,
        );
        let request = IsolatedRequest {
            home: self.data_home(),
            logical: conversation,
            workspace: w,
            binding: &selection.binding,
            model_selection: model.as_ref(),
            prompt: &prompt,
            authority: &authority,
        };
        let child = cancel.child_token();
        let content = request
            .group_speaker(&selection.instance, &child)
            .await
            .map_err(|e| match e {
                TaskFailure::Unavailable => unavailable(),
                TaskFailure::Failed => ProjectError::code("GROUP_SPEAKER_FAILED"),
                TaskFailure::Unknown => ProjectError::code("OUTCOME_UNKNOWN"),
            })?;
        if cancel.is_cancelled() || !authority() {
            return Err(unavailable());
        }
        let turn_id = format!("speaker-{conversation}");
        let message_id = if content.trim() == "NO_REPLY" {
            "silent".into()
        } else {
            let id = format!("{turn_id}-reply");
            let at = now_iso();
            self.conversations.append_message_idempotent(
                conversation,
                &json!({
                    "id":id,"role":"assistant","kind":"agent_reply","turnId":turn_id,
                    "turnKind":"group_speaker","content":content,"createdAt":at,"replyTo":[],
                }),
                &at,
                None,
            )?;
            id
        };
        Ok(AgentTurnOutcome {
            turn_id,
            end: TurnEndKind::ReplyCommitted { message_id },
            spawned_session_ids: vec![],
            messaged_session_ids: vec![],
            coordination_event_ids: vec![],
            matter_changes: vec![],
            tool_calls: 0,
            evidenced_results: vec![],
            question: None,
            failure_hold: None,
            failure_card_in_thread: false,
            delivery_commit_failed: false,
            halt_foreground: false,
        })
    }
}

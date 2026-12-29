//! A desktop send is known only at admission. The queue stores no login grant.
//! Hand the freshly committed attempt to the original lease, once, in memory.
use super::ProjectHostRuntime;
use crate::server::{ModelClient, ServerContext};
use peer_protocol::runtime_harness::RuntimeKind;
use peer_store::matter::v10 as db;
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct ManualSends(Mutex<HashMap<String, SendOrigin>>);

pub(super) struct SendOrigin {
    client: ModelClient,
    epoch: String,
    workspace: String,
    conversation: String,
    input: String,
    bot: String,
    generation: i64,
    policy: u64,
    provider: String,
    until: Instant,
}

impl SendOrigin {
    pub(super) fn connected(&self) -> bool {
        Instant::now() < self.until && self.client.current()
    }

    pub(super) fn matches(&self, input: &db::ClaimedInput) -> bool {
        let a = &input.admission;
        !input.isolated
            && !input.continuation
            && input.reissue_turn.is_none()
            && input.matter.is_none()
            && input.source_matter_id.is_none()
            && input.source_result_id.is_none()
            && a.binding.kind == RuntimeKind::Peer
            && a.bot == self.bot
            && a.generation == self.generation
            && a.policy_revision == self.policy
            && a.provider_digest == self.provider
    }
}

impl ManualSends {
    pub(super) fn take(
        &self,
        claim: &db::ClaimedTurnAttempt,
        item: &db::DueItem,
        epoch: &str,
        input: &db::ClaimedInput,
    ) -> Option<SendOrigin> {
        let origin = self.0.lock().ok()?.remove(&claim.attempt_id)?;
        (claim.lease_generation == 1
            && origin.epoch == epoch
            && origin.input == claim.input_id
            && origin.bot == item.bot_id
            && origin.workspace == item.workspace_id
            && origin.conversation == item.key
            && origin.matches(input)
            && origin.connected())
        .then_some(origin)
    }
}

impl ProjectHostRuntime {
    pub(crate) fn manual_send<'a>(
        &'a self,
        ctx: &ServerContext,
        params: &Value,
        conversation: Option<&'a str>,
        input: &str,
    ) -> Option<(&'a str, impl FnOnce(&str, &str, &db::InputAdmission) + 'a)> {
        let conversation = conversation?;
        let workspace = params["workspaceId"].as_str()?;
        let bot = params["registrationId"].as_str()?;
        let client = ctx.model_client()?;
        if !peer_protocol::delivery_receipt::valid_input(params)
            || params["conversationId"] != conversation
            || params["inputId"] != input
            || params.get("matterId").is_some()
            || !self.desktop_input_writer(workspace)
        {
            return None;
        }
        let epoch = self.host.lease_epoch(workspace)?;
        let (workspace, input, bot) = (workspace.to_owned(), input.to_owned(), bot.to_owned());
        Some((
            conversation,
            move |attempt: &str, logical: &str, a: &db::InputAdmission| {
                if a.bot != bot || logical != conversation || a.binding.kind != RuntimeKind::Peer {
                    return;
                }
                if let Ok(mut pending) = self.manual_sends.0.lock() {
                    let now = Instant::now();
                    pending.retain(|_, send| send.until > now);
                    pending.insert(
                        attempt.into(),
                        SendOrigin {
                            client,
                            epoch,
                            workspace,
                            input,
                            bot,
                            conversation: logical.into(),
                            generation: a.generation,
                            policy: a.policy_revision,
                            provider: a.provider_digest.clone(),
                            until: now + Duration::from_secs(120),
                        },
                    );
                }
            },
        ))
    }
}

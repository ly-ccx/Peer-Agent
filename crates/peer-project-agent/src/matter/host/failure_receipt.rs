use super::delivery_reply::{is_committed_reply_id, read_committed_message, visible_reply_content};
use super::*;
use peer_protocol::project_matter::{
    MatterFailureTransition, MatterRunFailure, MatterRunFailureReceipt,
};
use peer_store::matter::{Activity, MatterWrite};

fn failure_transition(run: &Value) -> Option<MatterFailureTransition> {
    if run["state"] == "unknown" {
        return Some(MatterFailureTransition::OutcomeUnknown);
    }
    match run["hostStatus"].as_str() {
        Some("failed") => Some(MatterFailureTransition::Failed),
        Some("blocked") => Some(MatterFailureTransition::Blocked),
        _ => None,
    }
}

fn safe_code(value: &Value) -> Option<&str> {
    value.as_str().filter(|code| {
        !code.is_empty()
            && code.len() <= 96
            && code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    })
}

impl MatterService {
    // Keep the wake and its settlement in the Matter thread. Only a parent
    // that already received this exact episode's card can see the reply.
    pub(crate) fn publish_failure_reply(
        &self,
        scope: &str,
        parent: &str,
        thread: &str,
        events: &[Value],
        reply_id: &str,
    ) -> Result<()> {
        let store = ConversationStore::new(&self.home);
        if events.is_empty() || !is_committed_reply_id(reply_id) {
            return Ok(());
        }
        let read = |id: &str, msg: &str| read_committed_message(&store, id, msg);
        for event in events {
            let payload = &event["payload"];
            if event["kind"] != "session_ended"
                || payload["status"] != "failed"
                || event["targetConversationId"] != thread
                || !event["matterOutboxId"].is_number()
            {
                return Ok(());
            }
            let key = crate::sha256_json(&json!([
                scope,
                thread,
                event["sessionId"],
                payload["followUpEpoch"].as_u64().unwrap_or(0)
            ]));
            let Some(card) = read(parent, &format!("matter-run-failure-{key}"))? else {
                return Ok(());
            };
            if card["card"] != "matter_run_failure" || card["cards"][0]["matterId"] != thread {
                return Ok(());
            }
        }
        let Some(reply) = read(thread, reply_id)? else {
            return Ok(());
        };
        let Some(at) = reply["createdAt"].as_str() else {
            return Ok(());
        };
        if reply["role"] != "assistant" || reply["kind"] != "agent_reply" {
            return Ok(());
        }
        let Some(raw_content) = reply["content"].as_str() else {
            return Ok(());
        };
        let Some(visible) = visible_reply_content(raw_content) else {
            return Ok(());
        };
        let id = crate::sha256_json(&json!([thread, reply_id]));
        let message = json!({
            "id": format!("matter-failure-reply-{id}"),
            "role": "assistant",
            "kind": "agent_reply",
            "content": visible,
            "createdAt": at,
        });
        store
            .append_message_idempotent(parent, &message, at, None)
            .map_err(|_| MatterStoreError::Unavailable)?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::matter) fn enqueue_run_failure_receipt(
        &self,
        tx: &MatterWrite<'_>,
        scope: &str,
        doc: &Value,
        activity: &Activity,
        plan: &Value,
        run: &Value,
    ) -> Result<()> {
        let Some(transition) = failure_transition(run) else {
            return Ok(());
        };
        if require_active(doc).is_err() {
            return Ok(());
        }
        let origin = &plan["delegationOrigin"];
        let Some(source) = origin["parentConversationId"].as_str() else {
            return Ok(());
        };
        let Some(profile) = crate::BotProfileStore::new(&self.home)
            .read(scope)
            .filter(crate::BotProfile::is_active)
        else {
            return Ok(());
        };
        let conversations = ConversationStore::new(&self.home);
        let profile_at_origin = crate::BotProfile {
            active_conversation_id: Some(source.to_owned()),
            ..profile
        };
        let read = |id: &str| conversations.read_metadata(id).ok()?.metadata;
        let Some(source_meta) = read(source) else {
            return Ok(());
        };
        if !crate::runtime_binding::direct_conversation_owned(
            &profile_at_origin,
            source,
            &source_meta,
        ) {
            return Ok(());
        }
        let Some(target) =
            crate::runtime_binding::resolve_active_direct_conversation_id(&profile_at_origin, read)
        else {
            return Ok(());
        };
        let id = matter_id(doc)?;
        let run_id = run["runId"]
            .as_str()
            .or_else(|| run["sessionId"].as_str())
            .ok_or_else(invalid)?;
        let epoch = run["followUpEpoch"].as_u64().unwrap_or(0);
        let episode_key = crate::sha256_json(&json!([scope, id, run_id, epoch]));
        let receipt_id = format!("matter-run-failure-{episode_key}");
        let failure = MatterRunFailureReceipt {
            matter_id: id.to_owned(),
            number: doc["number"].as_u64().ok_or_else(invalid)?,
            title: crate::runner::redact_continuity_text(doc["title"].as_str().unwrap_or(""), 160),
            transition,
            failure_code: safe_code(&run["failureCode"])
                .or_else(|| safe_code(&run["blockReason"]))
                .map(str::to_owned),
            diagnostic: serde_json::from_value::<MatterRunFailure>(run.clone()).unwrap_or_default(),
        };
        let mut card = json!(failure);
        card["cardId"] = json!(receipt_id);
        card["kind"] = json!("matter_run_failure");
        let legacy_keys = [
            MatterFailureTransition::OutcomeUnknown,
            MatterFailureTransition::Failed,
            MatterFailureTransition::Blocked,
        ]
        .map(|transition| crate::sha256_json(&json!([scope, id, run_id, epoch, transition])));
        tx.enqueue_run_failure_receipt(
            id,
            &activity.activity_id,
            [
                &episode_key,
                &legacy_keys[0],
                &legacy_keys[1],
                &legacy_keys[2],
            ],
            &json!({
                "transitionKey":episode_key,
                "targetConversationId":target,
                "receiptId":receipt_id,
                "createdAt":activity.created_at,
                "matterRevision":doc["revision"],
                "card":card,
            }),
        )?;
        Ok(())
    }

    pub(super) fn deliver_run_failure_receipt(
        &self,
        scope: &str,
        intent: &OutboxIntent,
    ) -> Result<Option<Value>> {
        let payload = &intent.payload;
        let target = payload["targetConversationId"]
            .as_str()
            .ok_or_else(invalid)?;
        let id = payload["receiptId"].as_str().ok_or_else(invalid)?;
        let at = payload["createdAt"].as_str().ok_or_else(invalid)?;
        let conversations = ConversationStore::new(&self.home);
        let profile = crate::BotProfileStore::new(&self.home).read(scope);
        let target_meta = conversations
            .read_metadata(target)
            .map_err(|_| MatterStoreError::Unavailable)?
            .metadata;
        if !profile
            .as_ref()
            .filter(|p| p.is_active())
            .zip(target_meta.as_ref())
            .is_some_and(|(p, meta)| {
                crate::runtime_binding::direct_conversation_owned(p, target, meta)
            })
        {
            self.settle(scope, intent)?;
            return Ok(None);
        }
        conversations
            .append_message_idempotent(
                target,
                &json!({
                    "id":id,
                    "kind":"system_card",
                    "role":"assistant",
                    "card":"matter_run_failure",
                    "content":"",
                    "createdAt":at,
                    "cards":[payload["card"]],
                }),
                at,
                None,
            )
            .map_err(|_| MatterStoreError::Unavailable)?;
        self.settle(scope, intent)?;
        Ok(Some(
            json!({"matterId":intent.matter_id,"revision":payload["matterRevision"]}),
        ))
    }
}

#[cfg(all(test, unix))]
mod tests;

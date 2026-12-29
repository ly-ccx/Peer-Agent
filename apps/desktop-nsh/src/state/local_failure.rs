//! Only a unique, locally rejected submit can be dismissed in this editor.
//! The same checks apply when rendering and again when using an action.
use super::{
    RuntimeBridge, RuntimeSnapshot, safely_dismissible,
    worker_queue::{QueueTargetKey, WorkerQueueStore},
};
use crate::rpc::ConversationRole;
use std::collections::HashSet;

pub(crate) fn unsent(s: &RuntimeSnapshot, ws: &str, queues: &WorkerQueueStore) -> HashSet<String> {
    let Some(thread) = s.conversations.get(ws) else {
        return HashSet::new();
    };
    if thread.local_failed_anchors.is_empty() {
        return HashSet::new();
    }
    let mut ids: HashSet<_> = thread
        .messages
        .iter()
        .filter(|m| {
            safely_dismissible(m)
                && thread.local_failed_anchors.contains_key(&m.id)
                && !thread.dismissed_failed_inputs.contains(&m.id)
                && !s.send_checks.contains_key(&m.id)
        })
        .map(|m| m.id.clone())
        .collect();
    if ids.is_empty() {
        return ids;
    }
    let logical = &thread.logical_conversation_id;
    let bound = s.main_runtime_conversation_id(ws);
    if !logical.is_empty() && bound.as_ref().is_some_and(|other| other != logical) {
        return HashSet::new();
    }
    if let Some(p) = s.projections.get(ws) {
        if p.reset_required
            || (!p.logical_conversation_id.is_empty()
                && !logical.is_empty()
                && &p.logical_conversation_id != logical)
        {
            return HashSet::new();
        }
        for attempt in &p.attempts {
            ids.remove(&attempt.input_id);
        }
    }
    reject_conflicts(thread, &mut ids, safely_dismissible);
    let fallback = format!("bot:{ws}");
    for id in [
        logical.as_str(),
        bound.as_deref().unwrap_or_default(),
        ws,
        &fallback,
    ]
    .into_iter()
    .filter(|v| !v.is_empty())
    .collect::<HashSet<_>>()
    {
        for item in queues.get(&QueueTargetKey::main_chat(ws, id)).items {
            ids.remove(&item.queue_id);
        }
    }
    ids
}

// Old dismissal lists were keyed only by input ID. A later confirmation,
// uncertain send or answer overrides the display preference. Keep the stored
// history and its recovery information intact.
pub(super) fn hidden_echoes(thread: &super::ConversationThreadState) -> HashSet<String> {
    let mut ids = thread.dismissed_failed_inputs.clone();
    reject_conflicts(thread, &mut ids, is_local_echo);
    ids
}

pub(super) fn is_local_echo(row: &crate::rpc::ConversationMessage) -> bool {
    row.role == ConversationRole::User
        && !row.id.is_empty()
        && row.input_id.as_ref() == Some(&row.id)
        && row.delivery_state == crate::rpc::DeliveryReceiptState::NeedsRecovery
        && row.turn_id.is_none()
        && (row.cards.is_empty() || safely_dismissible(row))
}

fn reject_conflicts(
    thread: &super::ConversationThreadState,
    ids: &mut HashSet<String>,
    eligible: fn(&crate::rpc::ConversationMessage) -> bool,
) {
    if let Some(notice) = &thread.delivery
        && notice.unknown
        && let Some(id) = &notice.input_id
    {
        ids.remove(id);
    }
    if let Some(live) = &thread.live_turn {
        for id in &live.reply_to {
            ids.remove(id);
        }
    }
    let mut seen = HashSet::new();
    for row in &thread.messages {
        if row.role == ConversationRole::Assistant {
            for id in &row.reply_to {
                ids.remove(id);
            }
        }
        if ids.contains(&row.id) && (!eligible(row) || !seen.insert(&row.id)) {
            ids.remove(&row.id);
        }
        if let Some(id) = &row.input_id
            && id != &row.id
        {
            ids.remove(id);
        }
    }
}

impl RuntimeBridge {
    pub fn remove_failed_input(&self, workspace: &str, input_id: &str) {
        self.dismiss_local(workspace, Some(input_id));
    }
    pub fn clear_all_failed_inputs(&self, workspace: &str) {
        self.dismiss_local(workspace, None);
    }
    fn dismiss_local(&self, workspace: &str, one: Option<&str>) {
        let mut dismissed = HashSet::new();
        self.update_snapshot(|s| {
            dismissed = unsent(s, workspace, &self.worker_queues);
            if let Some(id) = one {
                dismissed.retain(|key| key == id);
            }
            if dismissed.is_empty() {
                return;
            }
            let Some(thread) = s.conversations.get_mut(workspace) else {
                return;
            };
            thread.messages.retain(|row| !dismissed.contains(&row.id));
            for id in &dismissed {
                thread.local_failed_anchors.remove(id);
                thread.dismissed_failed_inputs.insert(id.clone());
            }
        });
        if !dismissed.is_empty() {
            if let Ok(mut map) = self.persisted_dismissals.lock() {
                map.entry(workspace.to_owned())
                    .or_default()
                    .extend(dismissed);
            }
            self.persist_dismissals();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        rpc::{ConversationCard, DeliveryReceiptState, FailureCardModel},
        state::optimistic_input,
    };

    #[test]
    fn a_label_does_not_override_a_reply_a_queue_a_collision_or_an_unknown_result() {
        let bridge = RuntimeBridge::new_isolated();
        bridge.update_snapshot(|s| {
            for id in [
                "unsent", "answered", "queued", "alias", "stale", "unknown", "server",
            ] {
                optimistic_input(s, "w", id, id, None, &[]);
                let conv = s.conversations.get_mut("w").unwrap();
                let m = conv.messages.find_mut(|m| m.id == id).unwrap();
                m.delivery_state = DeliveryReceiptState::NeedsRecovery;
                m.cards = vec![ConversationCard::Failure(FailureCardModel {
                    cause_code: if id == "unknown" {
                        "SUBMIT_TIMEOUT"
                    } else {
                        "SUBMIT_BACKPRESSURE"
                    }
                    .into(),
                    stage_label: if id == "server" {
                        "execution"
                    } else {
                        "submit"
                    }
                    .into(),
                    retryable: true,
                    ..Default::default()
                })];
            }
            let t = s.conversations.get_mut("w").unwrap();
            t.local_failed_anchors.remove("stale");
            t.messages.push(crate::rpc::ConversationMessage {
                id: "reply".into(),
                role: ConversationRole::Assistant,
                reply_to: vec!["answered".into()],
                ..Default::default()
            });
            t.messages.push(crate::rpc::ConversationMessage {
                id: "other".into(),
                role: ConversationRole::User,
                input_id: Some("alias".into()),
                ..Default::default()
            });
        });
        bridge.worker_queues.optimistic_enqueue(
            &QueueTargetKey::main_chat("w", "bot:w"),
            "queued".into(),
            "queued".into(),
            vec![],
            peer_contract::worker_delivery::WorkerDeliveryEngineKind::Peer,
            false,
            1,
        );
        assert_eq!(
            unsent(&bridge.snapshot(), "w", &bridge.worker_queues),
            HashSet::from(["unsent".to_owned()])
        );
        bridge.remove_failed_input("w", "alias");
        bridge.remove_failed_input("w", "queued");
        bridge.clear_all_failed_inputs("w");
        let state = bridge.snapshot();
        let t = &state.conversations["w"];
        assert_eq!(
            t.dismissed_failed_inputs,
            HashSet::from(["unsent".to_owned()])
        );
        assert_eq!(t.messages.len(), 8);
        assert!(t.messages.iter().all(|m| m.id != "unsent"));
    }

    #[test]
    fn old_local_dismissal_never_hides_later_delivery_replies_or_uncertainty() {
        use crate::rpc::ConversationMessage;
        let mut history = super::super::ConversationThreadState::default();
        for id in [
            "local",
            "confirmed",
            "unknown",
            "queued",
            "renamed",
            "replied",
            "pending",
        ] {
            history.dismissed_failed_inputs.insert(id.into());
            let delivery_state = match id {
                "confirmed" => DeliveryReceiptState::Received,
                "queued" => DeliveryReceiptState::Queued,
                "pending" => DeliveryReceiptState::Uncertain,
                _ => DeliveryReceiptState::NeedsRecovery,
            };
            let mut m = ConversationMessage {
                id: if id == "renamed" {
                    "stored-row".into()
                } else {
                    id.into()
                },
                input_id: Some(id.into()),
                role: ConversationRole::User,
                content: "body".into(),
                delivery_state,
                ..Default::default()
            };
            if id == "unknown" {
                m.cards = vec![ConversationCard::Failure(FailureCardModel {
                    cause_code: "SUBMIT_TIMEOUT".into(),
                    stage_label: "submit".into(),
                    ..Default::default()
                })];
            }
            history.messages.push(m);
        }
        history.messages.push(ConversationMessage {
            id: "reply".into(),
            role: ConversationRole::Assistant,
            reply_to: vec!["replied".into()],
            cards: vec![ConversationCard::Failure(Default::default())],
            ..Default::default()
        });
        let displayed = history.display_rows();
        assert_eq!(
            displayed.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            [
                "confirmed",
                "unknown",
                "queued",
                "stored-row",
                "replied",
                "pending",
                "reply"
            ]
        );
        assert_eq!(history.messages.len(), 8);
    }
}

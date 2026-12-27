//! Presentation for an unanswered submit. No dispatch payload or authority.
use super::*;
use peer_contract::delivery_receipt::{AdmissionEvidence, OriginalMethod, ReceiptQuery};
use peer_contract::worker_delivery::WorkerDeliveryTargetKind;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Check {
    workspace: String,
    query: Option<ReceiptQuery>,
    generation: Option<(u64, u64)>,
    waiting: bool,
    recorded: bool,
}

pub(crate) fn unknown(zh: bool) -> &'static str {
    if zh { "还不能确认是否送达，不会自动再发。" }
    else { "Delivery is unconfirmed. This message won’t be sent again automatically." }
}

pub(crate) fn unsupported(zh: bool) -> &'static str {
    if zh { "当前版本无法安全发送。原稿和附件已保留。" }
    else { "This version can’t send the message safely. Your draft and attachments are saved." }
}

pub(super) fn same_source(before: &RuntimeSnapshot, now: &RuntimeSnapshot, ws: &str) -> bool {
    let registration = |s: &RuntimeSnapshot| s.bots.iter().find(|b| b.workspace_id == ws)
        .and_then(|b| b.profile.registration_id.clone());
    let original = registration(before);
    now.connected && !now.reconnecting && now.generation == before.generation
        && before.edits.source.attachment == now.edits.source.attachment
        && original.is_some() && registration(now) == original
        && before.main_runtime_conversation_id(ws).is_some()
        && before.main_runtime_conversation_id(ws) == now.main_runtime_conversation_id(ws)
}

pub(super) fn identity(s: &RuntimeSnapshot, ws: &str, id: &str) -> Option<ReceiptQuery> {
    let bot = s.bots.iter().find(|b| b.workspace_id == ws)?;
    let q = ReceiptQuery {
        workspace_id: ws.into(),
        registration_id: bot.profile.registration_id.clone()?,
        target_kind: WorkerDeliveryTargetKind::MainChat,
        target_id: s.main_runtime_conversation_id(ws)?,
        method: OriginalMethod::Input,
        operation_id: id.into(),
    };
    q.valid().then_some(q)
}

pub(crate) fn label(s: &RuntimeSnapshot, ws: &str, id: &str, zh: bool) -> Option<&'static str> {
    let check = s.send_checks.get(id)?;
    if check.workspace != ws {
        return None;
    }
    if !s.connected || check.generation != Some((s.generation, s.edits.source.attachment))
        || check.query.is_none() || check.query != identity(s, ws, id)
    {
        return Some(unknown(zh));
    }
    Some(if check.waiting {
        if zh { "正在核对" } else { "Checking delivery…" }
    } else if check.recorded {
        if zh { "本机已记录，尚未确认送达。" }
        else { "Recorded locally. Delivery is still unconfirmed." }
    } else { unknown(zh) })
}

/// The local transport has not sent a frame. Release only that pending
/// editor lock and retire its provisional bubble. The draft stays in place.
pub(super) fn refused(bridge: &RuntimeBridge, ws: &str, id: &str) {
    bridge.settle_draft(id, false);
    bridge.update_snapshot(|s| {
        if let Some(c) = s.conversations.get_mut(ws) {
            c.messages.retain(|m| !(m.id == id && m.delivery_state == DeliveryReceiptState::Sending));
            c.local_failed_anchors.remove(id);
        }
        s.command_error = Some(unsupported(s.locale.starts_with("zh")).into());
    });
}

pub(super) async fn unanswered(
    rpc: &PeerRpcClient, bridge: &RuntimeBridge, before: &RuntimeSnapshot, ws: &str, id: &str,
) {
    let query = identity(before, ws, id);
    bridge.update_snapshot(|s| {
        s.send_checks.entry(id.into()).or_insert(Check {
            workspace: ws.into(), query, generation: None, waiting: false, recorded: false,
        });
    });
    reconcile(rpc, bridge).await;
}

pub(super) async fn reconcile(rpc: &PeerRpcClient, bridge: &RuntimeBridge) {
    if !bridge.current_reader(rpc) {
        return;
    }
    // At most one bounded read per operation and connection, including when
    // the disconnect event races the original response.
    let mut work = Vec::new();
    bridge.update_snapshot(|s| {
        if !s.connected || s.reconnecting {
            return;
        }
        for (id, check) in &s.send_checks {
            if let Some(q) = &check.query
                && check.generation != Some((s.generation, s.edits.source.attachment))
                && identity(s, &check.workspace, id).as_ref() == Some(q)
            {
                work.push(((s.generation, s.edits.source.attachment), q.clone()));
            }
        }
        for (generation, q) in &work {
            if let Some(check) = s.send_checks.get_mut(&q.operation_id) {
                check.generation = Some(*generation);
                check.waiting = false;
                check.recorded = false;
            }
        }
    });
    for (generation, q) in work {
        let publish = |waiting, recorded| {
            bridge.update_snapshot(|s| {
                if s.connected && !s.reconnecting && generation == (s.generation, s.edits.source.attachment)
                    && identity(s, &q.workspace_id, &q.operation_id).as_ref() == Some(&q)
                    && let Some(c) = s.send_checks.get_mut(&q.operation_id)
                    && c.query.as_ref() == Some(&q) && c.generation == Some(generation)
                {
                    c.waiting = waiting;
                    c.recorded = recorded;
                }
            });
        };
        let s = bridge.snapshot();
        if !bridge.current_reader(rpc) || (s.generation, s.edits.source.attachment) != generation || !s.connected
            || identity(&s, &q.workspace_id, &q.operation_id).as_ref() != Some(&q)
        {
            continue;
        }
        let read = tokio::time::timeout(std::time::Duration::from_secs(5), rpc.read_delivery_receipt(&q));
        tokio::pin!(read);
        let result = tokio::select! {
            biased;
            result = &mut read => result,
            _ = tokio::time::sleep(std::time::Duration::from_millis(181)) => {
                publish(true, false);
                read.await
            }
        };
        let recorded = matches!(result, Ok(Ok(ref r)) if r.matches(&q)
            && matches!(&r.evidence, AdmissionEvidence::Recorded { .. }));
        if bridge.current_reader(rpc) {
            publish(false, recorded);
        }
    }
}

#[test]
fn only_a_current_scoped_wait_can_show_checking() {
    let mut s = RuntimeSnapshot::default();
    let mut bot = BotListItem {
        workspace_id: "w".into(), logical_conversation_id: "L".into(), ..Default::default()
    };
    bot.profile.registration_id = Some("bot".into());
    s.bots.push(bot);
    s.connected = true;
    s.generation = 2;
    let original = identity(&s, "w", "op").unwrap();
    s.send_checks.insert("op".into(), Check {
        workspace: "w".into(), query: Some(original),
        generation: Some((2, s.edits.source.attachment)), waiting: true, recorded: false,
    });
    assert_eq!(label(&s, "w", "op", true), Some("正在核对"));
    assert_eq!(label(&s, "w", "op", false), Some("Checking delivery…"));
    assert_eq!(label(&s, "other", "op", true), None);
    assert_eq!(label(&s, "w", "other", true), None);
    let prior = s.clone();
    s.send_checks.get_mut("op").unwrap().waiting = false;
    assert_eq!(label(&s, "w", "op", false), Some(unknown(false)));
    s.send_checks.get_mut("op").unwrap().recorded = true;
    assert_eq!(label(&s, "w", "op", true), Some("本机已记录，尚未确认送达。"));
    assert!(same_source(&prior, &s, "w"));
    s.edits.source.attachment += 1;
    assert!(!same_source(&prior, &s, "w"));
    assert_eq!(label(&s, "w", "op", true), Some(unknown(true)));
    s = prior.clone();
    s.bots[0].profile.registration_id = Some("other".into());
    assert!(!same_source(&prior, &s, "w"));
    assert_eq!(label(&s, "w", "op", false), Some(unknown(false)));
}

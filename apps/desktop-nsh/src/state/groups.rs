//! Notifications refresh facts only. Only a foreground command selects a group.
use super::*;
pub(super) fn merge(s: &mut RuntimeSnapshot, rows: Vec<GroupChatView>) {
    for row in rows {
        let id = &row.meta.id;
        if let Some(existing) = s.groups.iter_mut().find(|g| g.meta.id == *id) {
            if row.meta.revision >= existing.meta.revision && row.latest_seq >= existing.latest_seq
            {
                *existing = row;
            }
        } else {
            s.groups.push(row);
        }
    }
    s.groups.sort_by(|a, b| {
        b.meta
            .updated_at
            .cmp(&a.meta.updated_at)
            .then(a.meta.id.cmp(&b.meta.id))
    });
}

pub(super) async fn refresh(
    rpc: &PeerRpcClient,
    b: &RuntimeBridge,
    id: &str,
    open: Option<&str>,
) -> bool {
    let generation = b.snapshot().generation;
    let current = rpc
        .call::<peer_contract::registry::GroupChatGet>(&peer_contract::responses::GroupGetParams {
            group_chat_id: id.to_owned(),
        })
        .await;
    let Ok(raw) = current else { return false };
    if !raw.ok {
        return false;
    }
    let effective_members = raw.effective_members.unwrap_or_default();
    let row = GroupChatView {
        meta: raw.meta.unwrap_or_default(),
        latest_seq: raw.latest_seq.unwrap_or_default(),
        preview: raw.preview.unwrap_or_default(),
        unread: raw.unread.unwrap_or_default(),
        bot_receipt: raw.bot_receipt,
    };
    if row.meta.id != id || row.meta.revision == 0 {
        return false;
    }
    let mut allowed = false;
    let raw_latest_seq = row.latest_seq;
    b.update_snapshot(|s| {
        if s.generation != generation {
            return;
        }
        if s.groups.iter().any(|g| {
            g.meta.id == id
                && (g.latest_seq > row.latest_seq || g.meta.revision > row.meta.revision)
        }) {
            return;
        }
        if row.meta.archived {
            s.groups.retain(|g| g.meta.id != id);
            return;
        }
        allowed = open.is_none_or(|ws| {
            row.receipt_for(ws) && effective_members.iter().any(|p| p.bot_id == ws)
        });
        merge(s, vec![row]);
    });
    let active = b
        .page_order
        .lock()
        .is_ok_and(|pages| matches!(pages.front(),Some(pages::Page::Group(g))if g==id));
    if allowed && open.is_none() && active {
        let latest = b
            .snapshot()
            .group_threads
            .get(id)
            .map_or(0, |t| t.latest_seq);
        if latest > 0
            && let Ok(win) = rpc.read_group_window(id, None, Some(latest), 60).await
            && win.ok
            && win.events.last().is_some_and(|e| e.seq == win.latest_seq)
            && win.events.iter().enumerate().all(|(i, e)| {
                e.group_id == id && e.seq == latest + 1 + i as u64 && !e.event_id.is_empty()
            })
        {
            b.update_snapshot(|s| {
                if s.generation != generation {
                    return;
                }
                let Some(thread) = s.group_threads.get_mut(id) else {
                    return;
                };
                if thread.latest_seq != latest {
                    return;
                }
                let mut all = thread.events.take_rows();
                all.extend(win.events);
                thread.events.replace(all);
                thread.latest_seq = win.latest_seq;
                thread.reconcile_activity();
            });
        } else if raw_latest_seq > latest {
            hydrate_group_window(rpc, b, id, None).await;
        }
    }
    allowed
}
#[test]
fn ordered_group_changes_do_not_overwrite_newer_receipts() {
    use serde_json::json;
    let mut s = RuntimeSnapshot::default();
    let g = |seq| {
        serde_json::from_value(json!({"meta":{"id":"g","memberBotIds":["a","b"],"revision":1},"latestSeq":seq,
        "botReceipt":{"groupChatId":"g","actorBotId":"a","status":"posted","messageId":"post","seq":2}})).unwrap()
    };
    merge(&mut s, vec![g(2)]);
    merge(&mut s, vec![g(2), g(1)]);
    assert_eq!(s.groups.len(), 1);
    assert_eq!(s.groups[0].latest_seq, 2);
    assert!(s.groups[0].receipt_for("a"));
    assert!(!s.groups[0].receipt_for("b"));
}

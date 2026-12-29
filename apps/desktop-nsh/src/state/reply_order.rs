//! Conversation sequence and reply identity are separate. The legacy queue
//! puts waiting inputs in the timeline before an earlier answer arrives.
//! That is the only reason to cross inputs in the committed order.
use super::*;

fn quote_user(user: &ConversationMessage) -> Option<QuoteReference> {
    let body = user.content.trim();
    let excerpt = if body.is_empty() {
        user.attachments.first()?.name.as_str()
    } else {
        body
    };
    Some(QuoteReference {
        message_id: user.id.clone(),
        sender_name: String::new(),
        excerpt: excerpt.chars().take(160).collect(),
    })
}

pub(super) fn position_replies(rows: &mut [Arc<ConversationMessage>]) {
    let mut inputs = std::collections::HashMap::new();
    let mut users = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        if row.role == ConversationRole::User {
            inputs.insert(row.id.clone(), users.len());
            if let Some(id) = &row.input_id {
                inputs.insert(id.clone(), users.len());
            }
            users.push(i);
        }
    }
    let mut last_answered = None;
    for i in 0..rows.len() {
        let row = &rows[i];
        if row.role != ConversationRole::Assistant {
            continue;
        }
        let Some(anchor) = row
            .reply_to
            .iter()
            .filter_map(|id| inputs.get(id))
            .max()
            .copied()
        else {
            continue;
        };
        let delayed = last_answered.is_some_and(|n| n > anchor)
            || users[anchor + 1..]
                .iter()
                .take_while(|&&index| index < i)
                .any(|&index| {
                    matches!(
                        rows[index].delivery_state,
                        DeliveryReceiptState::NeedsRecovery
                            | DeliveryReceiptState::Stopped
                            | DeliveryReceiptState::Uncertain
                    )
                });
        last_answered = Some(last_answered.map_or(anchor, |n: usize| n.max(anchor)));
        // A projected retry quote survives paging, including a page that
        // contains just the answer. The live row has only a reply reference.
        if row.quote.is_some() {
            continue;
        }
        if delayed {
            if row.reply_to.len() == 1
                && row.cards.is_empty()
                && users[anchor] < i
                && let Some(quote) = quote_user(&rows[users[anchor]])
            {
                Arc::make_mut(&mut rows[i]).quote = Some(quote);
            }
            continue;
        }
        if let Some(&next) = users.get(anchor + 1)
            && next < i
        {
            rows[next..=i].rotate_right(1);
            for user in &mut users[anchor + 1..] {
                if *user >= i {
                    break;
                }
                *user += 1;
            }
        }
    }
}

// Before history has committed the answer, the projection owns the retry
// lineage. It can arrive on either side of the first streaming delta.
pub(super) fn quote_live_retry(c: &mut ConversationThreadState, p: &ProjectionSnapshot) {
    let Some(live) = c.live_turn.as_ref().filter(|t| !t.finished) else {
        return;
    };
    let [anchor] = live.reply_to.as_slice() else {
        return;
    };
    let Some(user) = c.messages.iter().rev().find(|m| {
        m.role == ConversationRole::User && (m.id == *anchor || m.input_id.as_ref() == Some(anchor))
    }) else {
        return;
    };
    if !p.attempts.iter().any(|a| {
        a.parent_attempt_id.is_some()
            && a.superseded_by_attempt_id.is_none()
            && (user.input_id.as_ref() == Some(&a.input_id) || user.id == a.input_id)
            && matches!(
                a.state,
                peer_contract::projection::AttemptState::Running
                    | peer_contract::projection::AttemptState::Preparing
            )
    }) {
        return;
    }
    let Some(quote) = quote_user(user) else {
        return;
    };
    if let Some(m) = c.messages.find_mut(|m| {
        m.streaming
            && m.role == ConversationRole::Assistant
            && m.turn_id.as_ref() == Some(&live.turn_id)
            && m.quote.is_none()
            && m.reply_to == live.reply_to
    }) {
        m.quote = Some(quote);
    }
}

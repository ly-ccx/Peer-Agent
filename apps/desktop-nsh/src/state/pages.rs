//! Only resident history pages are evicted. A subsequent foreground selection
//! rehydrates the authoritative head before older cursors are offered again.
use super::*;
const COLD_PAGES: usize = 8;
const COLD_BYTES: usize = 16 * 1024 * 1024;
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Page {
    Bot(String),
    Group(String),
}
impl RuntimeBridge {
    pub(super) fn visit(&self, current: Page) {
        let Ok(mut order) = self.page_order.lock() else {
            return;
        };
        order.retain(|p| p != &current);
        order.push_front(current.clone());
        let Ok(mut s) = self.snapshot.lock() else {
            return;
        };
        for key in s
            .conversations
            .keys()
            .cloned()
            .map(Page::Bot)
            .chain(s.group_threads.keys().cloned().map(Page::Group))
        {
            if !order.contains(&key) {
                order.push_back(key);
            }
        }
        let mut pages = 0;
        let mut bytes = 0;
        let mut admit = |n: usize, size: usize| {
            let cost = n.div_ceil(60);
            if pages + cost > COLD_PAGES || size > COLD_BYTES - bytes {
                return false;
            }
            pages += cost;
            bytes += size;
            true
        };
        order.retain(|key| {
            if key == &current {
                return true;
            }
            match key {
                Page::Bot(id) => {
                    let Some(c) = s.conversations.get_mut(id) else {
                        return false;
                    };
                    if c.live_turn.as_ref().is_some_and(|live| !live.finished)
                        || c.messages.iter().any(|m| {
                            m.streaming
                                || m.role == ConversationRole::User
                                    && !matches!(
                                        m.delivery_state,
                                        DeliveryReceiptState::Replied
                                            | DeliveryReceiptState::Stopped
                                    )
                        })
                    {
                        return true;
                    }
                    let size = c
                        .messages
                        .iter()
                        .map(|m| {
                            std::mem::size_of_val(m)
                                + m.content.len()
                                + m.attachments
                                    .iter()
                                    .map(|a| {
                                        a.data_url.as_ref().map_or(0, String::len)
                                            + a.text.as_ref().map_or(0, String::len)
                                    })
                                    .sum::<usize>()
                        })
                        .sum();
                    if admit(c.messages.len(), size) {
                        return true;
                    }
                    c.messages.clear();
                    c.read = Default::default();
                    c.has_older = false;
                    c.next_before = None;
                }
                Page::Group(id) => {
                    let Some(c) = s.group_threads.get_mut(id) else {
                        return false;
                    };
                    if c.active_turn_id.is_some() {
                        return true;
                    }
                    let size = c
                        .events
                        .iter()
                        .map(|m| std::mem::size_of_val(m) + m.text.len())
                        .sum();
                    if admit(c.events.len(), size) {
                        return true;
                    }
                    c.events.clear();
                    c.read = Default::default();
                    c.has_older = false;
                    c.next_before_cursor = None;
                }
            }
            false
        });
    }
}

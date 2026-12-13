//! Cursor and layout state for the selected Core conversation. No local transcript.
use crate::{
    companion_store::Anchor,
    session::{Session, call, rows, string},
};
use nsh_core::{element::ScrollEvent, prelude::*};
use serde_json::{Value as V, json};
use std::{collections::HashSet, time::Duration};

#[derive(Clone, Copy)]
pub struct Timeline {
    pub anchor: Signal<Anchor>,
    pub cursor: Signal<String>,
    pub loading: Signal<bool>,
    pub fresh: Signal<bool>,
    pub epoch: Signal<u64>,
    restoring: Signal<bool>,
    scroll_seq: Signal<u64>,
    refresh: Signal<bool>,
}
impl Timeline {
    pub fn new() -> Self {
        Self {
            anchor: signal(Anchor::default()),
            cursor: signal(String::new()),
            loading: signal(false),
            fresh: signal(false),
            epoch: signal(0),
            restoring: signal(false),
            scroll_seq: signal(0),
            refresh: signal(false),
        }
    }
    pub fn reset(self, a: Anchor) {
        self.epoch.update(|n| *n += 1);
        self.anchor.set(a);
        self.cursor.set(String::new());
        self.loading.set(false);
        self.fresh.set(false);
        self.restoring.set(true);
        self.refresh.set(false);
    }
}
fn combine(messages: &mut Vec<V>, page: Vec<V>, older: bool) {
    let ids: HashSet<_> = page.iter().filter_map(|m| m["id"].as_str()).collect();
    messages.retain(|m| m["id"].as_str().is_some_and(|id| !ids.contains(id)));
    if older {
        messages.splice(0..0, page);
    } else {
        messages.extend(page);
    }
}
impl Session {
    pub fn scoped(self, method: &'static str, mut req: V) {
        // Local correlation only. Transport removes the stamp before encoding.
        req["_selection"] = json!(self.timeline.epoch.get_untracked());
        call(method, req)
    }
    pub fn history(self) {
        if self.timeline.loading.get_untracked() {
            self.timeline.refresh.set(true);
            return;
        }
        self.fetch("")
    }
    fn fetch(self, before: &str) {
        let t = self.timeline;
        if t.loading.get_untracked() {
            return;
        }
        let mut req = self.scope();
        req["latest"] = json!(true);
        req["limit"] = json!(20);
        req["kinds"] = json!(["user_input", "agent_reply"]);
        if !before.is_empty() {
            req["before"] = json!(before)
        }
        t.loading.set(true);
        self.scoped("project.bot.readConversation", req)
    }
    pub fn check_pending(self) {
        if self.composer.operations.with_untracked(Vec::is_empty)
            && self.composer.queued.with_untracked(Vec::is_empty)
        {
            return;
        }
        let mut req = self.scope();
        req["view"] = json!("interactions");
        req["limit"] = json!(100);
        self.scoped("project.bot.readConversation", req)
    }
    pub fn page(self, q: &V, r: &V) {
        let t = self.timeline;
        let older = q["before"].is_string();
        let first = self.messages.with_untracked(Vec::is_empty);
        let page: Vec<_> = rows(&r["messages"])
            .into_iter()
            .filter(|m| {
                m["id"].is_string()
                    && matches!(m["kind"].as_str(), Some("agent_reply" | "user_input"))
            })
            .collect();
        let next = string(&r["nextCursor"]);
        let anchor = t.anchor.get_untracked();
        t.loading.set(false);
        if older || first {
            t.cursor.set(if q["before"] == next {
                String::new()
            } else {
                next
            });
        }
        let old_tail = self
            .messages
            .with_untracked(|ms| ms.last().map(|m| m["id"].clone()));
        self.messages.update(|ms| combine(ms, page, older));
        self.composer.queued.update(|q| {
            q.retain(|p| {
                !self
                    .messages
                    .with_untracked(|ms| ms.iter().any(|m| m["inputId"] == p["inputId"]))
            })
        });
        let index = self
            .messages
            .with_untracked(|ms| ms.iter().position(|m| m["id"] == anchor.message_id));
        let cursor = t.cursor.get_untracked();
        println!(
            "{}",
            json!({"history":self.messages.with_untracked(Vec::len),"older":older,"more":!cursor.is_empty(),"bot":self.bot_id()})
        );
        if t.restoring.get_untracked()
            && !anchor.pinned_to_bottom
            && index.is_none()
            && !cursor.is_empty()
        {
            self.fetch(&cursor);
            return;
        }
        self.ready.set(true);
        if older || t.restoring.get_untracked() {
            let epoch = t.epoch.get_untracked();
            t.restoring.set(true);
            spawn(async move {
                timer(Duration::from_millis(24)).await;
                if t.epoch.get_untracked() != epoch {
                    return;
                }
                if let Some(i) = index.filter(|_| !anchor.pinned_to_bottom) {
                    self.list.scroll_to_index(
                        i as u32,
                        percentage(0.),
                        px(-anchor.offset_pt),
                        false,
                    );
                } else {
                    self.latest(false)
                }
                timer(Duration::from_millis(48)).await;
                if t.epoch.get_untracked() != epoch {
                    return;
                }
                t.restoring.set(false);
                if t.refresh.get_untracked() {
                    t.refresh.set(false);
                    self.history()
                }
            });
        } else {
            if old_tail
                != self
                    .messages
                    .with_untracked(|ms| ms.last().map(|m| m["id"].clone()))
            {
                self.arrived()
            }
            if t.refresh.get_untracked() {
                t.refresh.set(false);
                self.history()
            }
        }
    }
    pub fn latest(self, animated: bool) {
        self.timeline.fresh.set(false);
        self.timeline.anchor.set(Anchor::default());
        self.list.scroll_to_end(animated);
        self.persist();
    }
    pub fn arrived(self) {
        if self.timeline.anchor.with_untracked(|a| a.pinned_to_bottom) {
            self.list.scroll_to_end(true)
        } else {
            self.timeline.fresh.set(true)
        }
    }
    pub fn scrolled(self, event: &ScrollEvent) {
        let t = self.timeline;
        if t.restoring.get_untracked() || !self.ready.get_untracked() {
            return;
        }
        let pinned = event.content_size.height.0 - event.size.height.0 - event.offset.y.0 <= 48.;
        let near_top = event.offset.y.0 <= 170.;
        if pinned {
            t.fresh.set(false)
        }
        t.scroll_seq.update(|n| *n += 1);
        let seq = t.scroll_seq.get_untracked();
        let epoch = t.epoch.get_untracked();
        spawn(async move {
            let Some(pos) = self.list.measure_scroll_position().await else {
                return;
            };
            if epoch != t.epoch.get_untracked()
                || seq != t.scroll_seq.get_untracked()
                || t.restoring.get_untracked()
            {
                return;
            }
            let Some(id) = self
                .messages
                .with_untracked(|ms| ms.get(pos.index as usize).map(|m| string(&m["id"])))
            else {
                return;
            };
            let a = Anchor {
                message_id: id,
                offset_pt: pos.offset.0,
                pinned_to_bottom: pinned,
            };
            t.anchor.set(a.clone());
            let cursor = t.cursor.get_untracked();
            if near_top && !pinned && !cursor.is_empty() && !t.loading.get_untracked() {
                println!("{}", json!({"prependAnchor":a}));
                self.fetch(&cursor);
            }
            timer(Duration::from_millis(80)).await;
            if epoch == t.epoch.get_untracked() && seq == t.scroll_seq.get_untracked() {
                self.persist();
            }
        });
    }
}
#[test]
fn pages_overlap_without_duplicates() {
    let mut m = vec![json!({"id":"b"}), json!({"id":"c"})];
    combine(&mut m, vec![json!({"id":"a"}), json!({"id":"b"})], true);
    combine(&mut m, vec![json!({"id":"c"}), json!({"id":"d"})], false);
    assert_eq!(
        m.iter().map(|m| string(&m["id"])).collect::<Vec<_>>(),
        ["a", "b", "c", "d"]
    );
}

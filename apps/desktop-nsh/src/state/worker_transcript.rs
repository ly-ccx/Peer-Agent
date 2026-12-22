use serde_json::{Value, json};
use std::sync::Arc;
#[derive(Default, Clone, PartialEq)]
pub(crate) struct Transcript {
    pub rows: Vec<Arc<Value>>,
    pub cursor: Option<String>,
    pub stream: String,
    pub rev: u64,
    pub live: Option<Arc<Value>>,
    pub error: Option<String>,
}
impl Transcript {
    pub fn apply(&mut self, page: Value, tail: Value, older: bool) {
        self.error = None;
        if let Some(rows) = page["window"].as_array() {
            if older || self.rows.is_empty() {
                self.cursor = page["cursor"]
                    .as_str()
                    .filter(|_| page["hasMore"] == true)
                    .map(str::to_owned);
            }
            let mut past = Vec::new();
            for v in rows {
                let Some(id) = v["id"].as_str().filter(|s| !s.is_empty()) else {
                    continue;
                };
                if let Some(old) = self.rows.iter_mut().find(|r| r["id"] == id) {
                    if !older {
                        *old = Arc::new(v.clone());
                    }
                } else if !past.iter().any(|r: &Arc<Value>| r["id"] == id) {
                    past.push(Arc::new(v.clone()));
                }
            }
            if older {
                past.append(&mut self.rows);
                self.rows = past;
            } else {
                self.rows.extend(past);
            }
        }
        if older {
            return;
        }
        let stream = tail["streamId"].as_str().unwrap_or_default();
        let revision = tail["streamRevision"].as_u64().unwrap_or_default();
        if stream == self.stream && revision < self.rev {
            return;
        }
        self.stream = stream.into();
        self.rev = revision;
        self.live = None;
        if stream.is_empty() {
            return;
        }
        let id = tail["assistantMessageId"].as_str().unwrap_or(stream);
        if self.rows.iter().any(|m| m["id"] == id) {
            return;
        }
        let mut parts = tail["segments"].as_array().cloned().unwrap_or_default();
        if parts.is_empty()
            && let Some(t) = tail["accumulatedThinking"].as_str()
        {
            parts.push(json!({"type":"thinking","content":t}));
        }
        let mut seen = std::collections::HashSet::new();
        parts.retain(|s| {
            s["toolCallId"].as_str().is_none_or(|id| {
                seen.insert(id.to_owned())
                    && !self.rows.iter().any(|m| {
                        m["segments"]
                            .as_array()
                            .is_some_and(|a| a.iter().any(|r| r["toolCallId"] == id))
                    })
            })
        });
        self.live = Some(Arc::new(
            json!({"id":id,"role":"assistant","content":tail["accumulatedText"],"segments":parts,"live":tail["isStreaming"],"interrupted":tail["interrupted"]}),
        ));
    }
    pub fn get(&self, i: usize) -> Option<&Arc<Value>> {
        if i == self.rows.len() {
            self.live.as_ref()
        } else {
            self.rows.get(i)
        }
    }
}
#[test]
fn history_owns_settled_id_and_reset_replaces_tail() {
    let mut t = Transcript::default();
    let p = json!({"window":[{"id":"1"}]});
    let a = json!({"streamId":"worker-a","assistantMessageId":"2","streamRevision":1,"accumulatedText":"a"});
    t.apply(p.clone(), a.clone(), false);
    t.apply(
        Value::Null,
        json!({"streamId":"worker-a","streamRevision":3}),
        false,
    );
    t.apply(p, a, false);
    assert_eq!(t.rows.len(), 1);
    assert_eq!(t.rev, 3);
    t.apply(
        json!({"window":[{"id":"2"}]}),
        json!({"streamId":"worker-a","streamRevision":4,"assistantMessageId":"2"}),
        false,
    );
    assert!(t.live.is_none());
}

use serde_json::{Value, json};
use std::sync::Arc;
#[derive(Default, Clone, PartialEq)]
pub(crate) struct Transcript {
    pub rows: Vec<Arc<Value>>,
    pub cursor: Option<String>,
    pub stream: String,
    pub rev: u64,
    pub live: Option<Arc<Value>>,
    pub read: super::reads::Window,
}
pub(crate) fn source_time(row: &Value) -> Option<String> {
    ["createdAt", "at", "timestamp", "startedAt"]
        .into_iter()
        .find_map(|key| {
            let raw = row[key]
                .as_str()
                .map(str::to_owned)
                .or_else(|| row[key].as_i64().map(|v| v.to_string()))?;
            crate::local_time::instant(&raw).map(|_| raw)
        })
}

fn normalized_assistant_text(row: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(segs) = row["segments"].as_array() {
        for seg in segs {
            if seg["type"] == "text"
                && let Some(t) = seg["content"].as_str().map(str::trim)
                && !t.is_empty()
            {
                parts.push(t);
            }
        }
    }
    if parts.is_empty() {
        for key in ["content", "accumulatedText"] {
            if let Some(t) = row[key].as_str().map(str::trim)
                && !t.is_empty()
            {
                parts.push(t);
                break;
            }
        }
    }
    parts
        .join("\n")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn tool_call_ids(row: &Value) -> std::collections::HashSet<&str> {
    row["segments"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| s["type"] == "tool-call")
        .filter_map(|s| s["toolCallId"].as_str())
        .collect()
}

fn merge_segments_monotonically(old_segs: &[Value], new_segs: &[Value]) -> Vec<Value> {
    let mut merged: Vec<Value> = new_segs.to_vec();
    let mut index_by_tool: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    for (idx, seg) in merged.iter().enumerate() {
        if seg["type"] == "tool-call"
            && let Some(tid) = seg["toolCallId"].as_str().filter(|s| !s.is_empty())
        {
            index_by_tool.insert(tid.to_owned(), idx);
        }
    }
    // Preserve any tool-call steps already observed in memory that a stale
    // background snapshot omitted so step counters never regress (`54 -> 53 -> 54`).
    for old_seg in old_segs {
        if old_seg["type"] != "tool-call" {
            continue;
        }
        let Some(tid) = old_seg["toolCallId"].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        if let Some(&idx) = index_by_tool.get(tid) {
            if merged[idx]["result"].is_null() && !old_seg["result"].is_null() {
                merged[idx] = old_seg.clone();
            }
        } else {
            index_by_tool.insert(tid.to_owned(), merged.len());
            merged.push(old_seg.clone());
        }
    }
    // If incoming snapshot dropped prose text while old row already had prose, preserve it.
    let new_has_text = merged.iter().any(|s| {
        s["type"] == "text" && s["content"].as_str().is_some_and(|t| !t.trim().is_empty())
    });
    if !new_has_text {
        for old_seg in old_segs {
            if old_seg["type"] == "text"
                && old_seg["content"]
                    .as_str()
                    .is_some_and(|t| !t.trim().is_empty())
            {
                merged.push(old_seg.clone());
            }
        }
    }
    merged
}

fn merge_row_monotonically(old: &Value, incoming: &Value) -> Value {
    let mut next = incoming.clone();
    let old_segs = old["segments"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let new_segs = incoming["segments"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if !old_segs.is_empty() {
        let merged = merge_segments_monotonically(old_segs, new_segs);
        next["segments"] = Value::Array(merged);
    }
    let old_content = old["content"].as_str().unwrap_or_default();
    let new_content = next["content"].as_str().unwrap_or_default();
    if old_content.len() > new_content.len() && old_content.starts_with(new_content) {
        next["content"] = Value::String(old_content.to_owned());
    }
    if source_time(&next).is_none()
        && let Some(at) = source_time(old)
    {
        next["createdAt"] = json!(at);
    }
    next
}
impl Transcript {
    pub fn apply(&mut self, page: Value, tail: Value, older: bool) {
        if !page.is_null() {
            self.read = super::reads::Window::ready();
        }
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
                let mut v = v.clone();
                if source_time(&v).is_none()
                    && let Some(at) = self
                        .rows
                        .iter()
                        .chain(self.live.iter())
                        .find(|r| r["id"] == id)
                        .and_then(|r| source_time(r))
                {
                    v["createdAt"] = json!(at);
                }
                if let Some(old) = self.rows.iter_mut().find(|r| r["id"] == id) {
                    if !older {
                        let merged = merge_row_monotonically(old, &v);
                        if **old != merged {
                            *old = Arc::new(merged);
                        }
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
        let prior = self
            .live
            .as_ref()
            .filter(|_| self.stream == stream)
            .cloned();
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
        let is_explicit_terminal = tail["isStreaming"] == false;
        let is_terminal = tail["isStreaming"] != true;
        if is_terminal {
            let tail_turn = tail["turnId"].as_str().unwrap_or_default();
            let tail_text = normalized_assistant_text(&tail);
            let tail_tools = tool_call_ids(&tail);
            let persisted_dup = self.rows.iter().any(|m| {
                if m["role"] != "assistant" {
                    return false;
                }
                let m_turn = m["turnId"].as_str().unwrap_or_default();
                let m_tools = tool_call_ids(m);
                let has_new_tool = tail_tools.iter().any(|tid| !m_tools.contains(tid));
                let m_text = normalized_assistant_text(m);
                let text_covered =
                    tail_text.is_empty() || m_text == tail_text || m_text.contains(&tail_text);
                if !tail_turn.is_empty()
                    && m_turn == tail_turn
                    && !has_new_tool
                    && (is_explicit_terminal || text_covered)
                {
                    return true;
                }
                let shares_tool =
                    !tail_tools.is_empty() && tail_tools.iter().any(|tid| m_tools.contains(tid));
                let turn_compatible =
                    tail_turn.is_empty() || m_turn.is_empty() || tail_turn == m_turn;
                if shares_tool && !has_new_tool && turn_compatible && text_covered {
                    return true;
                }
                if is_explicit_terminal
                    && turn_compatible
                    && !has_new_tool
                    && !tail_text.is_empty()
                    && m_text == tail_text
                {
                    return true;
                }
                false
            });
            if persisted_dup {
                return;
            }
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
        let prior_same_turn = prior.as_ref().filter(|v| {
            v["id"] == id
                || (v["turnId"].is_string()
                    && !v["turnId"].as_str().unwrap_or_default().is_empty()
                    && v["turnId"] == tail["turnId"])
        });
        if let Some(prev) = prior_same_turn
            && let Some(prev_segs) = prev["segments"].as_array()
        {
            parts = merge_segments_monotonically(prev_segs, &parts);
        }
        let mut live_text = tail["accumulatedText"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if let Some(prev) = prior_same_turn {
            let prev_text = prev["content"].as_str().unwrap_or_default();
            if prev_text.len() > live_text.len() && prev_text.starts_with(&live_text) {
                live_text = prev_text.to_owned();
            }
        }
        let at = prior_same_turn
            .and_then(|v| source_time(v))
            .or_else(|| source_time(&tail));
        self.live = Some(Arc::new(
            json!({"createdAt":at,"streamFailure":tail["streamFailure"],"id":id,"turnId":tail["turnId"],"role":"assistant","content":live_text,"segments":parts,"live":tail["isStreaming"],"interrupted":tail["interrupted"]}),
        ));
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

// Group the presentation only. Keep raw message IDs for pagination and live reconciliation.
impl Transcript {
    pub(crate) fn turns(&self) -> Vec<Arc<Value>> {
        let mut out: Vec<Arc<Value>> = vec![];
        for m in self.rows.iter().chain(self.live.iter()) {
            let content = m["content"].as_str().unwrap_or_default().trim();
            if m["role"] != "assistant" {
                if !content.is_empty() {
                    out.push(m.clone())
                }
                continue;
            }
            let mut parts = m["segments"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|s| {
                    s["type"] == "tool-call"
                        || matches!(s["type"].as_str(), Some("text" | "thinking"))
                            && s["content"].as_str().is_some_and(|s| !s.trim().is_empty())
                })
                .cloned()
                .collect::<Vec<_>>();
            if !content.is_empty() && !parts.iter().any(|s| s["type"] == "text") {
                parts.push(json!({"type":"text","content":content}));
            }
            if parts.is_empty() && m["interrupted"] != true && !m["streamFailure"].is_object() {
                continue;
            }
            if let Some(prev) = out.last_mut()
                && prev["role"] == "assistant"
                && (m["turnId"].is_null()
                    || prev["turnId"].is_null()
                    || m["turnId"] == prev["turnId"])
            {
                let prev_closed = prev["interrupted"] == true || prev["streamFailure"].is_object();
                let m_has_tools = parts.iter().any(|s| s["type"] == "tool-call");
                let prev_text = normalized_assistant_text(prev);
                let m_text = normalized_assistant_text(m);
                let duplicate_terminal_tail =
                    prev_closed && !m_has_tools && !prev_text.is_empty() && prev_text == m_text;
                if duplicate_terminal_tail {
                    let group = Arc::make_mut(prev);
                    if group["turnId"].is_null() {
                        group["turnId"] = m["turnId"].clone();
                    }
                    if source_time(group).is_none() {
                        group["createdAt"] = json!(source_time(m));
                    }
                    if !group["streamFailure"].is_object() && m["streamFailure"].is_object() {
                        group["streamFailure"] = m["streamFailure"].clone();
                    }
                    continue;
                }
                if !prev_closed {
                    let group = Arc::make_mut(prev);
                    if group["turnId"].is_null() {
                        group["turnId"] = m["turnId"].clone()
                    }
                    if source_time(group).is_none() {
                        group["createdAt"] = json!(source_time(m));
                    }
                    let segments = group["segments"].as_array_mut().unwrap();
                    // A cumulative tail can repeat previously persisted prose and reasoning
                    // after its tool IDs have already been reconciled. Keep distinct turns.
                    if self.live.as_ref().is_some_and(|live| Arc::ptr_eq(live, m))
                        || m["turnId"].is_string()
                    {
                        let mut prior = segments.iter().filter(|s| s["type"] != "tool-call");
                        let mut prefix = 0;
                        for seg in &parts {
                            if seg["type"] == "tool-call" {
                                break;
                            }
                            if !prior.next().is_some_and(|old| {
                                old["type"] == seg["type"] && old["content"] == seg["content"]
                            }) {
                                break;
                            }
                            prefix += 1;
                        }
                        if prefix > 1
                            || (prefix == 1
                                && self.live.as_ref().is_some_and(|live| Arc::ptr_eq(live, m)))
                        {
                            parts.drain(..prefix);
                        }
                    }
                    segments.extend(parts);
                    for k in ["live", "interrupted", "streamFailure"] {
                        group[k] = m[k].clone()
                    }
                } else {
                    let mut row = (**m).clone();
                    row["segments"] = Value::Array(parts);
                    out.push(Arc::new(row))
                }
            } else {
                let mut row = (**m).clone();
                row["segments"] = Value::Array(parts);
                out.push(Arc::new(row))
            }
        }
        out
    }
}
#[test]
fn groups_visible_segments_without_mutating_history() {
    let mut t = Transcript::default();
    t.apply(json!({"window":[{"id":"empty","role":"assistant","content":"  "},{"id":"a","role":"assistant","segments":[{"type":"thinking","content":"plan"},{"type":"text","content":" "}]},{"id":"b","role":"assistant","turnId":"1","content":"done"},{"id":"c","role":"assistant","turnId":"2","content":"next"}]}),Value::Null,false);
    let turns = t.turns();
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0]["segments"].as_array().unwrap().len(), 2);
    assert_eq!(t.rows.len(), 4);
}

#[test]
fn cumulative_tail_does_not_duplicate_prose_or_thinking_across_tool_rows() {
    let mut t = Transcript::default();
    let mut parts = vec![json!({"type":"text","content":"我先读取权威规格文件。"})];
    for i in 0..4 {
        parts.push(json!({"type":"tool-call","toolCallId":i.to_string()}));
        parts.push(json!({"type":"thinking","content":format!("plan {i}")}));
    }
    let page = json!({"window":[{"role":"assistant","id":"saved","turnId":"a","segments":parts}]});
    parts.push(json!({"type":"text","content":"done"}));
    t.apply(
        page,
        json!({"streamId":"live","turnId":"a","segments":parts}),
        false,
    );
    let rows = t.turns();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["segments"], json!(parts));
    t.apply(
        Value::Null,
        json!({"streamId":"next","turnId":"b","segments":parts}),
        false,
    );
    assert_eq!(t.turns().len(), 2);
}

#[test]
fn worker_times_keep_source_through_settlement() {
    use chrono::{DateTime, Local};
    for stamp in [
        "2026-12-23T03:55:00Z",
        "2026-12-23T11:55:00+08:00",
        "2026-12-23T23:59:00Z",
    ] {
        let dt = DateTime::parse_from_rfc3339(stamp).unwrap();
        for value in [
            json!(stamp),
            json!(dt.timestamp_millis()),
            json!(dt.timestamp_millis().to_string()),
        ] {
            let mut t = Transcript::default();
            t.apply(
                Value::Null,
                json!({"streamId":"a","assistantMessageId":"id","at":value}),
                false,
            );
            t.apply(
                Value::Null,
                json!({"streamId":"a","assistantMessageId":"id","streamRevision":1}),
                false,
            );
            t.apply(json!({"window":[{"id":"id"}]}), Value::Null, false);
            assert_eq!(
                crate::local_time::display(&source_time(&t.rows[0]).unwrap()),
                dt.with_timezone(&Local).format("%H:%M").to_string()
            );
        }
    }
    assert!(source_time(&json!({"createdAt":"invalid"})).is_none());
}

#[test]
fn r41_repro_dedups_terminal_reattach_and_preserves_steps_and_time() {
    use chrono::{DateTime, Local};
    let mut parts = Vec::new();
    for i in 0..81 {
        parts.push(json!({"type":"tool-call","toolCallId":format!("call-{i}"),"tool":"read_file","result":"ok"}));
    }
    parts.push(json!({"type":"text","content":"已完成排查，Git 暂存权限被拒绝。"}));
    let created = "2026-12-23T10:46:00Z";
    let expected_time = DateTime::parse_from_rfc3339(created)
        .unwrap()
        .with_timezone(&Local)
        .format("%H:%M")
        .to_string();
    let page = json!({
        "window": [{
            "id": "external-worker-a1",
            "role": "assistant",
            "turnId": "turn-69",
            "createdAt": created,
            "interrupted": true,
            "segments": parts,
            "content": "已完成排查，Git 暂存权限被拒绝。"
        }]
    });
    // Terminal reattach snapshot with mismatched stream message ID, startedAt epoch, no steps.
    let started_ms = DateTime::parse_from_rfc3339("2026-12-23T10:46:05Z")
        .unwrap()
        .timestamp_millis();
    let tail = json!({
        "streamId": "worker-u1",
        "assistantMessageId": "worker-u1",
        "isStreaming": false,
        "interrupted": true,
        "startedAt": started_ms,
        "accumulatedText": "已完成排查，Git 暂存权限被拒绝。",
        "segments": []
    });
    let mut t = Transcript::default();
    t.apply(page, tail, false);
    assert!(t.live.is_none(), "duplicate terminal tail must be dropped");
    let turns = t.turns();
    assert_eq!(turns.len(), 1, "must render exactly 1 bubble");
    let tool_count = turns[0]["segments"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["type"] == "tool-call")
        .count();
    assert_eq!(tool_count, 81, "must preserve all 81 tool steps");
    assert_eq!(
        crate::local_time::display(&source_time(&turns[0]).unwrap()),
        expected_time
    );
    // Also verify source_time reads startedAt directly.
    assert!(source_time(&json!({"startedAt": started_ms})).is_some());
}

// A mounted Run serializes reads in worker_stream. Only verified snapshots
// survive unmount. Never use another epoch, registration or conversation.
use crate::rpc::worker_conversation::RunKey;
#[derive(Default)]
pub(super) struct Cache(std::collections::VecDeque<(RunKey, String, Transcript)>);
impl super::RuntimeBridge {
    pub(crate) fn worker_owner(&self, key: &RunKey) -> (u64, String) {
        let s = self.snapshot();
        (
            s.generation,
            s.bots
                .iter()
                .find(|b| b.workspace_id == key.ws)
                .map(|b| format!("{}:{}", s.generation, super::reads::registration(b)))
                .unwrap_or_default(),
        )
    }
    pub(crate) fn worker_cached(&self, key: &RunKey) -> Transcript {
        let (_, owner) = self.worker_owner(key);
        if owner.is_empty() || key.expected.is_none() {
            return Transcript::default();
        }
        self.worker_history
            .lock()
            .ok()
            .and_then(|c| {
                c.0.iter()
                    .find(|(k, bot, _)| k == key && bot == &owner)
                    .map(|(_, _, t)| t.clone())
            })
            .unwrap_or_default()
    }
    pub(crate) fn cache_worker(&self, key: &RunKey, owner: &str, t: &Transcript) {
        if owner.is_empty() || key.expected.is_none() || !t.read.confirmed {
            return;
        }
        if let Ok(mut c) = self.worker_history.lock() {
            c.0.retain(|(k, _, _)| k != key);
            if t.rows.len() <= 120 {
                c.0.push_front((key.clone(), owner.into(), t.clone()));
                c.0.truncate(8);
            }
        }
    }
}

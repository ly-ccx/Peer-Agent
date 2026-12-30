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

fn inherit_segment_clock(target: &mut Value, source: &Value) {
    for k in ["startedAtMs", "endedAtMs", "durationMs", "offsetMs"] {
        if target[k].is_null() && source[k].is_number() {
            target[k] = source[k].clone();
        }
    }
}

fn inherit_turn_clock(target: &mut Value, source: &Value) {
    if target["turnId"].is_string()
        && source["turnId"].is_string()
        && target["turnId"] != source["turnId"]
    {
        return;
    }
    let incoming = &source["workerTiming"];
    if incoming.is_object()
        && !target["workerTiming"]["endedAtMs"].is_number()
        && (target["workerTiming"].is_null() || incoming["endedAtMs"].is_number())
    {
        target["workerTiming"] = incoming.clone();
    }
    for k in [
        "startedAtMs",
        "endedAtMs",
        "durationMs",
        "modelSpans",
        "traceModelSpans",
    ] {
        if target[k].is_null() && !source[k].is_null() {
            target[k] = source[k].clone();
        }
    }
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
                let previous = std::mem::replace(&mut merged[idx], old_seg.clone());
                inherit_segment_clock(&mut merged[idx], &previous);
            } else {
                inherit_segment_clock(&mut merged[idx], old_seg);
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
    inherit_turn_clock(&mut next, old);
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
        if stream.is_empty() {
            // A closed stream and the history commit are separate observations.
            // Keep only visible prose in this verified RunKey until its own
            // assistant message is visible. Never promote it to a history row.
            if let Some(row) = &mut self.live {
                let text = normalized_assistant_text(row);
                if text.is_empty()
                    || self.rows.iter().any(|stored| {
                        if stored["role"] != "assistant" || stored["kind"] == "direct_tool_step" {
                            return false;
                        }
                        let body = normalized_assistant_text(stored);
                        !body.is_empty()
                            && (stored["id"] == row["id"]
                                || (row["turnId"].as_str().is_some_and(|id| !id.is_empty())
                                    && row["turnId"] == stored["turnId"]
                                    && body.contains(&text)))
                    })
                {
                    self.live = None;
                } else if row["pendingHistory"] != true {
                    let view = Arc::make_mut(row);
                    view["live"] = json!(false);
                    view["pendingHistory"] = json!(true);
                }
            }
            return;
        }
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
        let id = tail["assistantMessageId"].as_str().unwrap_or(stream);
        let prior_same_turn = prior.as_ref().filter(|v| {
            if v["turnId"].is_string()
                && tail["turnId"].is_string()
                && v["turnId"] != tail["turnId"]
            {
                return false;
            }
            v["id"] == id
                || (v["turnId"].is_string()
                    && !v["turnId"].as_str().unwrap_or_default().is_empty()
                    && v["turnId"] == tail["turnId"])
        });
        if self
            .rows
            .iter()
            .any(|m| m["id"] == id && m["kind"] != "direct_tool_step")
        {
            return;
        }
        let is_explicit_terminal = tail["isStreaming"] == false;
        let is_terminal = tail["isStreaming"] != true;
        if is_terminal {
            let tail_turn = tail["turnId"].as_str().unwrap_or_default();
            let mut tail_text = normalized_assistant_text(&tail);
            if let Some(prev) = prior_same_turn {
                let old = normalized_assistant_text(prev);
                if old.len() > tail_text.len() && old.starts_with(&tail_text) {
                    tail_text = old;
                }
            }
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
                if !tail_turn.is_empty() && m_turn == tail_turn && !has_new_tool && text_covered {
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
            s["toolCallId"]
                .as_str()
                .is_none_or(|id| seen.insert(id.to_owned()))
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
        let pending = is_explicit_terminal
            && (!live_text.trim().is_empty()
                || parts.iter().any(|s| {
                    s["type"] == "text"
                        && s["content"].as_str().is_some_and(|t| !t.trim().is_empty())
                }));
        let mut live = json!({"createdAt":at,"pendingHistory":pending,"streamFailure":tail["streamFailure"],"id":id,"turnId":tail["turnId"],"role":"assistant","content":live_text,"segments":parts,"live":tail["isStreaming"],"interrupted":tail["interrupted"]});
        inherit_turn_clock(&mut live, &tail);
        if let Some(prev) = prior_same_turn {
            if live["workerTiming"].is_null() || prev["workerTiming"]["endedAtMs"].is_number() {
                inherit_turn_clock(&mut live, prev);
            }
        }
        if live["workerTiming"].is_null()
            && tail["isStreaming"] == true
            && tail["startedAt"].is_number()
        {
            live["startedAtMs"] = tail["startedAt"].clone();
        }
        self.live = Some(Arc::new(live));
    }
}
#[test]
fn worker_final_text_outlives_terminal_tool_rows_until_receipted() {
    let mut t = Transcript::default();
    let page = json!({"window":[
        {"role":"user","id":"input","content":"audit"},
        {"role":"assistant","id":"call","turnId":"run","kind":"direct_tool_step",
         "segments":[{"type":"tool-call","toolCallId":"tool","result":"read"}]},
        {"role":"assistant","id":"terminal","turnId":"run","kind":"direct_tool_step",
         "content":"","runtimeProtocol":{"phase":"terminal","status":"completed"}}
    ]});
    let mut tail = json!({"streamId":"worker-s","turnId":"run","assistantMessageId":"external-worker-1",
        "streamRevision":11,"accumulatedText":"部分核验完成。完整报告","isStreaming":true});
    t.apply(page.clone(), tail.clone(), false);
    tail["streamRevision"] = json!(12);
    tail["isStreaming"] = json!(false);
    t.apply(page.clone(), tail.clone(), false);
    assert_eq!(t.turns().len(), 2);
    assert_eq!(
        normalized_assistant_text(&t.turns()[1]),
        "部分核验完成。完整报告"
    );
    t.apply(page.clone(), Value::Null, false);
    assert_eq!(
        normalized_assistant_text(&t.turns()[1]),
        "部分核验完成。完整报告"
    );
    assert_eq!(tool_call_ids(&t.turns()[1]).len(), 1);
    assert_ne!(t.turns()[1]["live"], true);
    assert_eq!(t.turns()[1]["pendingHistory"], true);
    let saved = json!({"window":[{"role":"assistant","id":"external-worker-1","turnId":"run","content":"保存后的完整报告"}]});
    t.apply(saved, Value::Null, false);
    assert!(t.live.is_none());
    assert_eq!(normalized_assistant_text(&t.turns()[1]), "保存后的完整报告");
    t.apply(page, tail, false);
    assert!(t.live.is_none());
}

#[test]
fn worker_missing_tail_never_becomes_a_duplicate_or_a_new_turn() {
    let mut t = Transcript::default();
    let mut tail = json!({"streamId":"worker-s","turnId":"first","assistantMessageId":"result",
        "streamRevision":1,"isStreaming":true,"accumulatedText":"only on screen"});
    t.apply(Value::Null, tail.clone(), false);
    tail["isStreaming"] = json!(false);
    tail["streamRevision"] = json!(2);
    tail["accumulatedText"] = json!("");
    t.apply(
        json!({"window":[{"id":"tool-step","turnId":"first","role":"assistant","content":""}]}),
        tail,
        false,
    );
    assert_eq!(normalized_assistant_text(&t.turns()[0]), "only on screen");
    t.apply(json!({"window":[]}), Value::Null, false);
    assert_eq!(normalized_assistant_text(&t.turns()[0]), "only on screen");
    t.apply(json!({"window":[{"role":"assistant","turnId":"first","id":"alias","content":"only on screen"}]}),Value::Null,false);
    assert_eq!(t.turns().len(), 1);
    assert!(t.live.is_none());
    t.apply(Value::Null,json!({"streamId":"worker-t","turnId":"second","assistantMessageId":"result-2","accumulatedText":"new","isStreaming":true}),false);
    assert_eq!(t.turns().len(), 2);
    assert_eq!(normalized_assistant_text(&t.turns()[1]), "new");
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
                    inherit_turn_clock(group, m);
                    let segments = group["segments"].as_array_mut().unwrap();
                    // Resolve repeated calls before comparing the cumulative text prefix.
                    // Otherwise each repeated tool interrupts that prefix and duplicates the rest.
                    let by_id = segments
                        .iter()
                        .enumerate()
                        .filter_map(|(i, s)| {
                            let id = s["toolCallId"].as_str().filter(|s| !s.is_empty())?;
                            Some((id.to_owned(), i))
                        })
                        .collect::<std::collections::HashMap<_, _>>();
                    parts.retain(|part| {
                        let Some(&i) = part["toolCallId"].as_str().and_then(|id| by_id.get(id))
                        else {
                            return true;
                        };
                        let previous = &mut segments[i];
                        inherit_segment_clock(previous, part);
                        if previous["result"].is_null() && !part["result"].is_null() {
                            previous["result"] = part["result"].clone();
                        }
                        false
                    });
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
                    for k in ["live", "interrupted", "streamFailure", "pendingHistory"] {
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

fn worker_owner_key(s: &super::RuntimeSnapshot, ws: &str) -> String {
    s.bots
        .iter()
        .find(|b| b.workspace_id == ws)
        .map(|b| {
            format!(
                "{}:{}:{}:{}",
                s.generation,
                s.read_connection_epoch,
                s.workspace_read_epoch(ws),
                super::reads::registration(b)
            )
        })
        .unwrap_or_default()
}

impl super::RuntimeBridge {
    #[cfg(test)]
    pub(crate) fn worker_owner(&self, key: &RunKey) -> (u64, String) {
        let s = self.snapshot();
        (s.generation, worker_owner_key(&s, &key.ws))
    }
    pub(crate) fn worker_connection_state(
        &self,
        key: &RunKey,
    ) -> (bool, bool, bool, (u64, String)) {
        let s = self.snapshot();
        let owner = worker_owner_key(&s, &key.ws);
        (s.ready, s.connected, s.reconnecting, (s.generation, owner))
    }
    pub(crate) fn worker_cached(&self, key: &RunKey) -> Transcript {
        let (_, connected, _, (_, owner)) = self.worker_connection_state(key);
        if !connected || owner.is_empty() || key.expected.is_none() {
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
        let (_, connected, _, (_, current_owner)) = self.worker_connection_state(key);
        if !connected || current_owner != owner {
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

#[test]
fn first_read_gap_worker_cache_rejects_disconnected_reuse_and_stale_owner_overwrite() {
    let bridge = super::RuntimeBridge::new_isolated();
    let key = RunKey {
        ws: "ws-worker".into(),
        session: "sess-1".into(),
        epoch: 1,
        expected: Some("worker-conv-1".into()),
    };
    bridge.update_snapshot(|s| {
        s.ready = true;
        s.connected = true;
        s.generation = 1;
        s.bots.push(crate::rpc::BotListItem {
            workspace_id: "ws-worker".into(),
            bot_id: "bot-w1".into(),
            ..Default::default()
        });
    });

    let (_, owner_g1) = bridge.worker_owner(&key);
    assert!(!owner_g1.is_empty());
    let mut t1 = Transcript::default();
    t1.apply(
        json!({"window":[{"id":"gen1-msg","role":"assistant","content":"旧代消息"}]}),
        Value::Null,
        false,
    );
    bridge.cache_worker(&key, &owner_g1, &t1);
    assert_eq!(
        bridge.worker_cached(&key).rows.len(),
        1,
        "reverse control: current connected owner must read cached confirmed transcript"
    );

    // After disconnect, worker_cached must not reuse stale pre-disconnect content.
    bridge.update_snapshot(|s| s.connected = false);
    assert!(
        bridge.worker_cached(&key).rows.is_empty(),
        "disconnected worker mount must not reuse stale cached rows"
    );

    // Reconnect under generation 2 and cache gen-2 content; late gen-1 cache_worker must not evict it.
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 2;
    });
    let (_, owner_g2) = bridge.worker_owner(&key);
    assert_ne!(owner_g1, owner_g2);
    let mut t2 = Transcript::default();
    t2.apply(
        json!({"window":[{"id":"gen2-msg","role":"assistant","content":"新代消息"}]}),
        Value::Null,
        false,
    );
    bridge.cache_worker(&key, &owner_g2, &t2);
    bridge.cache_worker(&key, &owner_g1, &t1);

    let cached = bridge.worker_cached(&key);
    assert_eq!(cached.rows.len(), 1);
    assert_eq!(
        cached.rows[0]["id"], "gen2-msg",
        "stale gen-1 cache_worker must not evict or overwrite gen-2 cache"
    );
}

#[cfg(test)]
#[test]
fn r2_gap_f6_same_gen_reconnect_and_same_name_workspace_aba_reject_stale_worker_cache() {
    let bridge = super::RuntimeBridge::new_isolated();
    let key = RunKey {
        ws: "ws-worker-aba".into(),
        session: "sess-aba".into(),
        epoch: 1,
        expected: Some("worker-conv-aba".into()),
    };
    bridge.update_snapshot(|s| {
        s.ready = true;
        s.connected = true;
        s.generation = 1;
        s.bots.push(crate::rpc::BotListItem {
            workspace_id: "ws-worker-aba".into(),
            bot_id: "bot-same-name".into(),
            ..Default::default()
        });
    });
    let (_, owner_before) = bridge.worker_owner(&key);
    let mut t_pre = Transcript::default();
    t_pre.apply(
        json!({"window":[{"id":"pre-disc-msg","role":"assistant","content":"断连前旧行"}]}),
        Value::Null,
        false,
    );
    bridge.cache_worker(&key, &owner_before, &t_pre);
    assert_eq!(bridge.worker_cached(&key).rows.len(), 1);

    // 1. Same-generation disconnect -> reconnect must mint a new owner identity so pre-disconnect
    // cache cannot revive and late cache_worker writes cannot overwrite post-reconnect cache.
    bridge.update_snapshot(|s| s.connected = false);
    bridge.update_snapshot(|s| s.connected = true);
    let (_, owner_reconnected) = bridge.worker_owner(&key);
    assert_ne!(
        owner_before, owner_reconnected,
        "F6: same-generation reconnect must advance worker owner epoch"
    );
    assert!(
        bridge.worker_cached(&key).rows.is_empty(),
        "F6: same-generation reconnect must not reuse pre-disconnect cached transcript"
    );
    let mut t_post = Transcript::default();
    t_post.apply(
        json!({"window":[{"id":"post-reco-msg","role":"assistant","content":"同代重连新行"}]}),
        Value::Null,
        false,
    );
    bridge.cache_worker(&key, &owner_reconnected, &t_post);
    bridge.cache_worker(&key, &owner_before, &t_pre);
    assert_eq!(
        bridge.worker_cached(&key).rows[0]["id"],
        "post-reco-msg",
        "F6: pre-disconnect owner must not overwrite post-reconnect cache"
    );

    // 2. Same-name workspace remove + re-add at same generation must advance owner identity.
    bridge.update_snapshot(|s| s.bots.retain(|b| b.workspace_id != "ws-worker-aba"));
    bridge.update_snapshot(|s| {
        s.bots.push(crate::rpc::BotListItem {
            workspace_id: "ws-worker-aba".into(),
            bot_id: "bot-same-name".into(),
            ..Default::default()
        });
    });
    let (_, owner_readded) = bridge.worker_owner(&key);
    assert_ne!(
        owner_reconnected, owner_readded,
        "F6: same-name workspace remove+readd must advance worker owner epoch"
    );
    assert!(
        bridge.worker_cached(&key).rows.is_empty(),
        "F6: same-name re-added workspace must not revive pre-removal cache"
    );
    bridge.cache_worker(&key, &owner_reconnected, &t_post);
    assert!(
        bridge.worker_cached(&key).rows.is_empty(),
        "F6: pre-removal owner must not write into same-name re-added workspace cache"
    );
}

#[test]
fn r46_repeated_calls_gain_timing_without_duplicating_text_or_leaking_to_a_successor() {
    let mut t = Transcript::default();
    let old = json!({"id":"saved","role":"assistant","turnId":"first","segments":[
        {"type":"text","content":"start"},{"type":"tool-call","toolCallId":"common","tool":"read"},
        {"type":"thinking","content":"item"}]});
    let mut tail = json!({"streamId":"worker-stream","streamRevision":2,"isStreaming":true,"turnId":"first",
        "workerTiming":{"startedAtMs":1000},"segments":old["segments"]});
    tail["segments"][1]["startedAtMs"] = json!(1200);
    tail["segments"][1]["endedAtMs"] = json!(1300);
    tail["segments"][1]["result"] = json!("ok");
    t.apply(json!({"window":[old]}), tail.clone(), false);
    let rows = t.turns();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["segments"], tail["segments"]);
    assert_eq!(rows[0]["workerTiming"]["startedAtMs"], 1000);
    assert!(t.rows[0]["segments"][1]["result"].is_null());
    tail["turnId"] = json!("next");
    tail["streamRevision"] = json!(3);
    tail["segments"] = json!([{"type":"tool-call","tool":"read","toolCallId":"common"}]);
    tail["workerTiming"] = Value::Null;
    t.apply(Value::Null, tail.clone(), false);
    let rows = t.turns();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1]["segments"], tail["segments"]);
    assert!(rows[1]["workerTiming"].is_null());
}

//! Bounded in-memory stream registry for Classic Chat/Plan streams.
//! Maintains active streaming state, reattach snapshots (including 5-minute
//! terminal retention), and pending permission approval waiters.

use peer_runtime::{CancellationToken, session_host::LocalPermissionDecision};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::oneshot;

const MAX_STREAMS: usize = 256;
const TERMINAL_RETENTION: Duration = Duration::from_secs(300);
pub const MAX_STREAM_TEXT_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_STREAM_THINKING_BYTES: usize = 1024 * 1024;
pub const MAX_STREAM_TOOL_RESULT_BYTES: usize = 16 * 1024;
const MAX_STREAM_SEGMENTS: usize = 1024;
const STREAM_TRUNCATION_MARKER: &str = "\n… [实时预览已达上限 / Stream preview truncated]";

#[derive(Clone, Copy)]
struct StreamLimits {
    max_text_bytes: usize,
    max_thinking_bytes: usize,
    max_tool_result_bytes: usize,
    max_segments: usize,
}

impl Default for StreamLimits {
    fn default() -> Self {
        Self {
            max_text_bytes: MAX_STREAM_TEXT_BYTES,
            max_thinking_bytes: MAX_STREAM_THINKING_BYTES,
            max_tool_result_bytes: MAX_STREAM_TOOL_RESULT_BYTES,
            max_segments: MAX_STREAM_SEGMENTS,
        }
    }
}

fn clip_utf8_prefix(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn clip_utf8_head_tail(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    const SEP: &str = " … ";
    if max_bytes <= SEP.len() + 8 {
        return clip_utf8_prefix(s, max_bytes).to_owned();
    }
    let budget = max_bytes - SEP.len();
    let head_budget = (budget * 3) / 5;
    let tail_budget = budget - head_budget;
    let head = clip_utf8_prefix(s, head_budget);
    let mut tail_start = s.len().saturating_sub(tail_budget);
    while tail_start < s.len() && !s.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    if tail_start <= head.len() {
        return s.to_owned();
    }
    format!("{head}{SEP}{}", &s[tail_start..])
}

pub struct PendingPermission {
    pub tool_call_id: String,
    pub call: Value,
    pub reply: Option<oneshot::Sender<LocalPermissionDecision>>,
}

struct StreamEntry {
    stream_id: String,
    conversation_id: String,
    assistant_message_id: String,
    turn_id: Option<String>,
    stream_failure: Option<Value>,
    worker_timing: Option<peer_contract::reply_trace::WorkerTiming>,
    started_at_ms: i64,
    running: bool,
    terminal_status: Option<String>,
    interrupted: bool,
    ended_at: Option<Instant>,
    revision: u64,
    accumulated_text: String,
    accumulated_thinking: String,
    text_truncated: bool,
    thinking_truncated: bool,
    segments: Vec<Value>,
    tool_started_at: HashMap<String, i64>,
    usage: Option<Value>,
    lifetime_usage: Option<Value>,
    cancel: CancellationToken,
    pending_permissions: HashMap<String, PendingPermission>,
}

#[derive(Debug, Clone)]
struct CompactionEntry {
    phase: &'static str,
    stream_id: String,
    percent: Option<f64>,
    manual: bool,
    started_at_ms: i64,
    failed_at_ms: Option<i64>,
    error_code: Option<String>,
    message: Option<String>,
    budget: Option<Value>,
}

#[derive(Default)]
struct RegistryInner {
    limits: StreamLimits,
    order: Vec<String>,
    streams: HashMap<String, StreamEntry>,
    compactions: HashMap<String, CompactionEntry>,
}

#[derive(Clone, Default)]
pub struct ClassicStreamRegistry {
    inner: Arc<Mutex<RegistryInner>>,
}

pub fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

impl RegistryInner {
    fn prune_expired(&mut self, now: Instant) {
        let expired: Vec<String> = self
            .streams
            .iter()
            .filter(|(_, entry)| {
                !entry.running
                    && entry.ended_at.is_some_and(|ended| {
                        now.saturating_duration_since(ended) > TERMINAL_RETENTION
                    })
            })
            .map(|(id, _)| id.clone())
            .collect();
        if !expired.is_empty() {
            for id in &expired {
                self.streams.remove(id);
            }
            let removed: HashSet<&str> = expired.iter().map(String::as_str).collect();
            self.order.retain(|id| !removed.contains(id.as_str()));
        }

        while self.streams.len() > MAX_STREAMS {
            if let Some(pos) = self
                .order
                .iter()
                .position(|id| self.streams.get(id).is_some_and(|e| !e.running))
            {
                let id = self.order.remove(pos);
                self.streams.remove(&id);
            } else {
                break;
            }
        }
    }
}

impl ClassicStreamRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_limits(max_text_bytes: usize, max_thinking_bytes: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(RegistryInner {
                limits: StreamLimits {
                    max_text_bytes,
                    max_thinking_bytes,
                    ..StreamLimits::default()
                },
                ..RegistryInner::default()
            })),
        }
    }

    pub fn register_stream(
        &self,
        stream_id: &str,
        conversation_id: &str,
        assistant_message_id: &str,
        cancel: CancellationToken,
    ) -> Result<(), &'static str> {
        let mut inner = self.inner.lock().map_err(|_| "registry_poisoned")?;
        inner.prune_expired(Instant::now());
        if inner
            .streams
            .get(stream_id)
            .is_some_and(|existing| existing.running)
        {
            return Err("duplicate_active_stream");
        }
        if inner.streams.contains_key(stream_id) {
            inner.streams.remove(stream_id);
            inner.order.retain(|id| id != stream_id);
        }
        inner.order.push(stream_id.to_owned());
        inner.streams.insert(
            stream_id.to_owned(),
            StreamEntry {
                stream_id: stream_id.to_owned(),
                conversation_id: conversation_id.to_owned(),
                assistant_message_id: assistant_message_id.to_owned(),
                turn_id: None,
                stream_failure: None,
                worker_timing: None,
                started_at_ms: now_epoch_ms(),
                running: true,
                terminal_status: None,
                interrupted: false,
                ended_at: None,
                revision: 0,
                accumulated_text: String::new(),
                accumulated_thinking: String::new(),
                text_truncated: false,
                thinking_truncated: false,
                segments: Vec::new(),
                tool_started_at: HashMap::new(),
                usage: None,
                lifetime_usage: None,
                cancel,
                pending_permissions: HashMap::new(),
            },
        );
        Ok(())
    }

    pub fn set_stream_identity(
        &self,
        stream_id: &str,
        assistant_message_id: Option<&str>,
        turn_id: Option<&str>,
    ) {
        if let Ok(mut inner) = self.inner.lock()
            && let Some(entry) = inner.streams.get_mut(stream_id)
        {
            if let Some(id) = assistant_message_id.filter(|s| !s.is_empty()) {
                entry.assistant_message_id = id.to_owned();
            }
            if let Some(turn) = turn_id.filter(|s| !s.is_empty()) {
                entry.turn_id = Some(turn.to_owned());
            }
        }
    }

    pub fn set_stream_failure(&self, stream_id: &str, failure: Option<Value>) {
        if let Ok(mut inner) = self.inner.lock()
            && let Some(entry) = inner.streams.get_mut(stream_id)
            && entry.running
        {
            entry.stream_failure = failure;
        }
    }

    pub(crate) fn record_worker_timing(
        &self,
        id: &str,
        timing: peer_contract::reply_trace::WorkerTiming,
        tool: Option<peer_runtime::conversation_host::WorkerToolTime>,
    ) {
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        let Some(entry) = inner.streams.get_mut(id).filter(|e| e.running) else {
            return;
        };
        if entry.worker_timing.as_ref().is_some_and(|prev| {
            prev.ended_at_ms.is_some() || prev.started_at_ms != timing.started_at_ms
        }) {
            return;
        }
        if let Some(tool) = tool {
            // The regular event registered this call. Replace receive time with
            // the driver's coordinates, including an explicitly unknown start.
            if let Some(s) = entry
                .segments
                .iter_mut()
                .rev()
                .find(|s| s["type"] == "tool-call" && s["toolCallId"] == tool.call_id)
            {
                s["startedAtMs"] = json!(tool.started_at_ms);
                s["endedAtMs"] = json!(tool.ended_at_ms);
                s["durationMs"] = json!(
                    tool.ended_at_ms
                        .zip(tool.started_at_ms)
                        .and_then(|(end, start)| end.checked_sub(start))
                        .filter(|n| *n >= 0)
                );
            }
        } else if entry.worker_timing.as_ref() == Some(&timing) {
            return;
        }
        entry.worker_timing = Some(timing);
        entry.revision += 1;
    }

    pub(crate) fn revision(&self, id: &str) -> Option<u64> {
        Some(self.inner.lock().ok()?.streams.get(id)?.revision)
    }

    // The latest tool boundary belongs to an earlier, committed model step.
    pub(crate) fn reset_preview(&self, id: &str) {
        if let Ok(mut inner) = self.inner.lock() {
            let limits = inner.limits;
            if let Some(entry) = inner.streams.get_mut(id)
                && entry.running
            {
                entry.revision += 1;
                while entry
                    .segments
                    .last()
                    .is_some_and(|seg| seg["type"] != "tool-call")
                {
                    let seg = entry.segments.pop().unwrap();
                    let target = if seg["type"] == "thinking" {
                        &mut entry.accumulated_thinking
                    } else {
                        &mut entry.accumulated_text
                    };
                    let drop_len = seg["content"].as_str().unwrap_or_default().len();
                    let new_len = target.len().saturating_sub(drop_len);
                    target.truncate(new_len);
                }
                entry.text_truncated = entry.accumulated_text.len() >= limits.max_text_bytes;
                entry.thinking_truncated =
                    entry.accumulated_thinking.len() >= limits.max_thinking_bytes;
            }
        }
    }

    pub fn append_text_delta(&self, stream_id: &str, delta: &str) -> Option<(u64, String)> {
        if delta.is_empty() {
            return None;
        }
        let mut inner = self.inner.lock().ok()?;
        let limits = inner.limits;
        let entry = inner.streams.get_mut(stream_id)?;
        if !entry.running || entry.text_truncated {
            return None;
        }
        let can_extend_last = entry.segments.last().is_some_and(|last| {
            last["type"] == "text" && last.get("content").is_some_and(Value::is_string)
        });
        if !can_extend_last && entry.segments.len() >= limits.max_segments {
            entry.text_truncated = true;
            return None;
        }
        let remaining = limits
            .max_text_bytes
            .saturating_sub(entry.accumulated_text.len());
        let accepted = if delta.len() <= remaining {
            delta.to_owned()
        } else {
            entry.text_truncated = true;
            let prefix = clip_utf8_prefix(delta, remaining);
            let mut out = String::with_capacity(prefix.len() + STREAM_TRUNCATION_MARKER.len());
            out.push_str(prefix);
            out.push_str(STREAM_TRUNCATION_MARKER);
            out
        };
        entry.revision += 1;
        entry.accumulated_text.push_str(&accepted);
        if let Some(last) = entry.segments.last_mut()
            && last["type"] == "text"
            && let Some(Value::String(content)) = last.get_mut("content")
        {
            content.push_str(&accepted);
        } else {
            entry
                .segments
                .push(json!({ "type": "text", "content": accepted }));
        }
        Some((entry.revision, accepted))
    }

    pub fn append_thinking_delta(
        &self,
        stream_id: &str,
        delta: &str,
        kind: &str,
    ) -> Option<(u64, String)> {
        if delta.is_empty() {
            return None;
        }
        let mut inner = self.inner.lock().ok()?;
        let limits = inner.limits;
        let entry = inner.streams.get_mut(stream_id)?;
        if !entry.running || entry.thinking_truncated {
            return None;
        }
        let can_extend_last = entry.segments.last().is_some_and(|last| {
            last["type"] == "thinking"
                && last["kind"].as_str().unwrap_or("") == kind
                && last.get("content").is_some_and(Value::is_string)
        });
        if !can_extend_last && entry.segments.len() >= limits.max_segments {
            entry.thinking_truncated = true;
            return None;
        }
        let remaining = limits
            .max_thinking_bytes
            .saturating_sub(entry.accumulated_thinking.len());
        let accepted = if delta.len() <= remaining {
            delta.to_owned()
        } else {
            entry.thinking_truncated = true;
            let prefix = clip_utf8_prefix(delta, remaining);
            let mut out = String::with_capacity(prefix.len() + STREAM_TRUNCATION_MARKER.len());
            out.push_str(prefix);
            out.push_str(STREAM_TRUNCATION_MARKER);
            out
        };
        entry.revision += 1;
        entry.accumulated_thinking.push_str(&accepted);
        if let Some(last) = entry.segments.last_mut()
            && last["type"] == "thinking"
            && last["kind"].as_str().unwrap_or("") == kind
            && let Some(Value::String(content)) = last.get_mut("content")
        {
            content.push_str(&accepted);
        } else {
            entry
                .segments
                .push(json!({ "type": "thinking", "content": accepted, "kind": kind }));
        }
        Some((entry.revision, accepted))
    }

    pub fn record_tool_prepared(
        &self,
        stream_id: &str,
        tool_call_id: &str,
        tool: &str,
        display_name: &str,
        args: &Value,
    ) -> i64 {
        let started_at_ms = now_epoch_ms();
        if let Ok(mut inner) = self.inner.lock() {
            let limits = inner.limits;
            if let Some(entry) = inner.streams.get_mut(stream_id)
                && entry.running
            {
                if !tool_call_id.is_empty()
                    && let Some(existing) = entry.segments.iter_mut().rev().find(|seg| {
                        seg["type"] == "tool-call"
                            && seg["toolCallId"].as_str() == Some(tool_call_id)
                    })
                {
                    if !tool.is_empty() {
                        existing["tool"] = json!(tool);
                    }
                    if !display_name.is_empty() {
                        existing["displayName"] = json!(display_name);
                    }
                    if args.as_object().is_some_and(|map| !map.is_empty()) {
                        existing["args"] = args.clone();
                    }
                    entry.revision += 1;
                    return existing["startedAtMs"].as_i64().unwrap_or(started_at_ms);
                }
                entry.revision += 1;
                entry
                    .tool_started_at
                    .insert(tool_call_id.to_owned(), started_at_ms);
                if entry.segments.len() < limits.max_segments {
                    entry.segments.push(json!({
                        "type": "tool-call",
                        "tool": tool,
                        "displayName": display_name,
                        "args": args,
                        "toolCallId": tool_call_id,
                        "startedAtMs": started_at_ms,
                    }));
                }
            }
        }
        started_at_ms
    }

    pub fn record_tool_settled(
        &self,
        stream_id: &str,
        tool_call_id: &str,
        stream_result: &str,
    ) -> (Option<i64>, i64, Option<i64>) {
        let ended_at_ms = now_epoch_ms();
        let mut started_at_ms = None;
        let mut duration_ms = None;
        if let Ok(mut inner) = self.inner.lock() {
            let max_result = inner.limits.max_tool_result_bytes;
            if let Some(entry) = inner.streams.get_mut(stream_id) {
                let bounded_result = clip_utf8_head_tail(stream_result, max_result);
                entry.revision += 1;
                started_at_ms = entry.tool_started_at.get(tool_call_id).copied();
                if let Some(start) = started_at_ms {
                    duration_ms = Some((ended_at_ms - start).max(0));
                }
                let mut matched_unsettled = false;
                for seg in entry.segments.iter_mut().rev() {
                    if seg["type"] == "tool-call"
                        && seg["toolCallId"].as_str() == Some(tool_call_id)
                        && seg.get("result").is_none()
                    {
                        seg["result"] = json!(bounded_result);
                        if let Some(start) = started_at_ms {
                            seg["startedAtMs"] = json!(start);
                        }
                        seg["endedAtMs"] = json!(ended_at_ms);
                        if let Some(dur) = duration_ms {
                            seg["durationMs"] = json!(dur);
                        }
                        matched_unsettled = true;
                        break;
                    }
                }
                if !matched_unsettled
                    && let Some(seg) = entry.segments.iter_mut().rev().find(|seg| {
                        seg["type"] == "tool-call"
                            && seg["toolCallId"].as_str() == Some(tool_call_id)
                    })
                {
                    seg["result"] = json!(bounded_result);
                    if let Some(start) = started_at_ms {
                        seg["startedAtMs"] = json!(start);
                    }
                    seg["endedAtMs"] = json!(ended_at_ms);
                    if let Some(dur) = duration_ms {
                        seg["durationMs"] = json!(dur);
                    }
                }
            }
        }
        (started_at_ms, ended_at_ms, duration_ms)
    }

    pub fn record_usage(&self, stream_id: &str, usage: Value) {
        if let Ok(mut inner) = self.inner.lock()
            && let Some(entry) = inner.streams.get_mut(stream_id)
        {
            entry.usage = Some(usage);
        }
    }

    pub fn register_permission_waiter(
        &self,
        stream_id: &str,
        tool_call_id: &str,
        call: Value,
        reply: oneshot::Sender<LocalPermissionDecision>,
    ) {
        if let Ok(mut inner) = self.inner.lock()
            && let Some(entry) = inner.streams.get_mut(stream_id)
        {
            entry.pending_permissions.insert(
                tool_call_id.to_owned(),
                PendingPermission {
                    tool_call_id: tool_call_id.to_owned(),
                    call,
                    reply: Some(reply),
                },
            );
        }
    }

    pub fn clear_permission_waiter(&self, stream_id: &str, tool_call_id: &str) {
        if let Ok(mut inner) = self.inner.lock()
            && let Some(entry) = inner.streams.get_mut(stream_id)
        {
            entry.pending_permissions.remove(tool_call_id);
        }
    }

    pub fn decide_permission(
        &self,
        tool_call_id: &str,
        decision: LocalPermissionDecision,
    ) -> Result<bool, &'static str> {
        let sender = {
            let mut inner = self.inner.lock().map_err(|_| "registry_poisoned")?;
            let mut found = None;
            for entry in inner.streams.values_mut() {
                if let Some(mut perm) = entry.pending_permissions.remove(tool_call_id) {
                    found = perm.reply.take();
                    break;
                }
            }
            found
        };
        if let Some(tx) = sender {
            Ok(tx.send(decision).is_ok())
        } else {
            Ok(false)
        }
    }

    pub fn finish_stream(
        &self,
        stream_id: &str,
        terminal_status: &str,
        interrupted: bool,
        usage: Option<Value>,
        lifetime_usage: Option<Value>,
    ) {
        if let Ok(mut inner) = self.inner.lock() {
            let now = Instant::now();
            if let Some(entry) = inner.streams.get_mut(stream_id) {
                if !entry.running {
                    return;
                }
                entry.running = false;
                entry.revision += 1;
                entry.terminal_status = Some(terminal_status.to_owned());
                entry.interrupted = interrupted;
                entry.ended_at = Some(now);
                if usage.is_some() {
                    entry.usage = usage;
                }
                if lifetime_usage.is_some() {
                    entry.lifetime_usage = lifetime_usage;
                }
                entry.pending_permissions.clear();

                let dangling_note = match terminal_status {
                    "aborted" => Some("工具调用已中断（生成停止）"),
                    "error" => Some("工具调用已中断（连接出错）"),
                    "done" => Some("工具结果未返回（本轮已结束）"),
                    _ => None,
                };
                if let Some(note) = dangling_note {
                    for seg in &mut entry.segments {
                        if seg["type"] == "tool-call" && seg.get("result").is_none() {
                            seg["result"] = json!(note);
                        }
                    }
                }
            }
            inner.prune_expired(now);
        }
    }

    pub fn abort_stream(&self, stream_id: &str) -> Option<(String, CancellationToken)> {
        let mut inner = self.inner.lock().ok()?;
        let entry = inner.streams.get_mut(stream_id)?;
        if !entry.running {
            return None;
        }
        entry.cancel.cancel();
        for (_, mut perm) in entry.pending_permissions.drain() {
            if let Some(tx) = perm.reply.take() {
                let _ = tx.send(LocalPermissionDecision::Cancel);
            }
        }
        Some((entry.conversation_id.clone(), entry.cancel.clone()))
    }

    pub fn cancel_all(&self) {
        if let Ok(mut inner) = self.inner.lock() {
            for entry in inner.streams.values_mut() {
                entry.cancel.cancel();
                for (_, mut perm) in entry.pending_permissions.drain() {
                    if let Some(tx) = perm.reply.take() {
                        let _ = tx.send(LocalPermissionDecision::Cancel);
                    }
                }
            }
        }
    }

    pub fn active_for_conversation(&self, conversation_id: &str) -> Option<(String, String)> {
        let inner = self.inner.lock().ok()?;
        inner.order.iter().rev().find_map(|id| {
            let e = inner.streams.get(id)?;
            (e.running && e.conversation_id == conversation_id)
                .then(|| (e.stream_id.clone(), e.assistant_message_id.clone()))
        })
    }

    pub fn begin_compaction(&self, conversation_id: &str, stream_id: &str, manual: bool) {
        if conversation_id.is_empty() || stream_id.is_empty() {
            return;
        }
        if let Ok(mut inner) = self.inner.lock() {
            inner.compactions.insert(
                conversation_id.to_owned(),
                CompactionEntry {
                    phase: "running",
                    stream_id: stream_id.to_owned(),
                    percent: None,
                    manual,
                    started_at_ms: now_epoch_ms(),
                    failed_at_ms: None,
                    error_code: None,
                    message: None,
                    budget: None,
                },
            );
        }
    }

    pub fn fail_compaction(
        &self,
        conversation_id: &str,
        stream_id: &str,
        error_code: &str,
        message: &str,
        budget: Option<Value>,
    ) {
        if conversation_id.is_empty() || stream_id.is_empty() {
            return;
        }
        if let Ok(mut inner) = self.inner.lock()
            && let Some(entry) = inner.compactions.get_mut(conversation_id)
            && entry.stream_id == stream_id
        {
            entry.phase = "failed";
            entry.failed_at_ms = Some(now_epoch_ms());
            entry.error_code = Some(error_code.to_owned());
            entry.message = Some(message.to_owned());
            entry.budget = budget;
        }
    }

    pub fn end_compaction(&self, conversation_id: &str, stream_id: Option<&str>) {
        if conversation_id.is_empty() {
            return;
        }
        if let Ok(mut inner) = self.inner.lock() {
            let should_remove = inner.compactions.get(conversation_id).is_some_and(|entry| {
                stream_id.is_none_or(|sid| sid.is_empty() || entry.stream_id == sid)
            });
            if should_remove {
                inner.compactions.remove(conversation_id);
            }
        }
    }

    pub fn get_compaction(&self, conversation_id: &str) -> Value {
        if conversation_id.is_empty() {
            return Value::Null;
        }
        let Ok(inner) = self.inner.lock() else {
            return Value::Null;
        };
        let Some(entry) = inner.compactions.get(conversation_id) else {
            return Value::Null;
        };
        if entry.phase == "failed" {
            json!({
                "compacting": false,
                "phase": "failed",
                "streamId": entry.stream_id,
                "manual": entry.manual,
                "startedAt": entry.started_at_ms,
                "errorCode": entry.error_code,
                "message": entry.message,
                "failedAt": entry.failed_at_ms,
                "budget": entry.budget.clone().unwrap_or(Value::Null),
            })
        } else {
            json!({
                "compacting": true,
                "streamId": entry.stream_id,
                "percent": entry.percent,
                "manual": entry.manual,
                "startedAt": entry.started_at_ms,
            })
        }
    }

    pub fn reattach(&self, stream_id: Option<&str>, conversation_id: Option<&str>) -> Value {
        let Ok(mut inner) = self.inner.lock() else {
            return Value::Null;
        };
        inner.prune_expired(Instant::now());

        let selected_id = if let Some(sid) = stream_id.filter(|s| !s.is_empty()) {
            inner.streams.get(sid).map(|e| e.stream_id.clone())
        } else if let Some(cid) = conversation_id.filter(|s| !s.is_empty()) {
            inner
                .order
                .iter()
                .rev()
                .find_map(|id| {
                    let e = inner.streams.get(id)?;
                    (e.conversation_id == cid && e.running).then(|| id.clone())
                })
                .or_else(|| {
                    inner.order.iter().rev().find_map(|id| {
                        let e = inner.streams.get(id)?;
                        (e.conversation_id == cid).then(|| id.clone())
                    })
                })
        } else {
            let active: Vec<&StreamEntry> = inner.streams.values().filter(|e| e.running).collect();
            if active.len() == 1 {
                Some(active[0].stream_id.clone())
            } else {
                None
            }
        };

        let Some(entry) = selected_id.and_then(|id| inner.streams.get(&id)) else {
            return Value::Null;
        };

        let pending_permissions: Vec<Value> = entry
            .pending_permissions
            .values()
            .map(|p| {
                json!({
                    "toolCallId": p.tool_call_id,
                    "streamId": entry.stream_id,
                    "call": p.call,
                })
            })
            .collect();

        let mut snapshot = json!({
            "streamId": entry.stream_id,
            "conversationId": entry.conversation_id,
            "assistantMessageId": entry.assistant_message_id,
            "turnId": entry.turn_id,
            "startedAt": entry.started_at_ms,
            "createdAt": entry.started_at_ms,
            "streamRevision": entry.revision,
            "accumulatedText": entry.accumulated_text,
            "accumulatedThinking": entry.accumulated_thinking,
            "segments": entry.segments,
            "isStreaming": entry.running,
            "terminalStatus": if entry.running { Value::Null } else { json!(entry.terminal_status) },
            "interrupted": if entry.running { false } else { entry.interrupted },
            "streamFailure": if entry.running { Value::Null } else { entry.stream_failure.clone().unwrap_or(Value::Null) },
            "usage": entry.usage,
            "lifetimeUsage": entry.lifetime_usage,
            "pendingPermissions": pending_permissions,
        });
        if let Some(clock) = &entry.worker_timing {
            snapshot["workerTiming"] = json!(clock);
        }
        snapshot
    }

    pub fn is_active(&self, conversation_id: &str) -> bool {
        let Ok(inner) = self.inner.lock() else {
            return false;
        };
        inner
            .streams
            .values()
            .any(|entry| entry.running && entry.conversation_id == conversation_id)
    }

    pub fn active_snapshot(&self) -> peer_contract::events::ActiveStreams {
        let Ok(mut inner) = self.inner.lock() else {
            return peer_contract::events::ActiveStreams {
                conversation_ids: vec![],
                streams: vec![],
                stream_id: None,
                conversation_id: None,
            };
        };
        inner.prune_expired(Instant::now());
        let mut conversation_ids = Vec::new();
        let mut seen_cids = HashSet::new();
        let mut streams = Vec::new();
        for id in &inner.order {
            if let Some(entry) = inner.streams.get(id)
                && entry.running
            {
                if seen_cids.insert(entry.conversation_id.clone()) {
                    conversation_ids.push(entry.conversation_id.clone());
                }
                streams.push(peer_contract::events::StreamIdentity {
                    stream_id: entry.stream_id.clone(),
                    conversation_id: entry.conversation_id.clone(),
                    started_at: Some(entry.started_at_ms),
                    stream_revision: None,
                    error: None,
                });
            }
        }
        peer_contract::events::ActiveStreams {
            conversation_ids,
            streams,
            stream_id: None,
            conversation_id: None,
        }
    }
    pub fn list_active(&self) -> Value {
        json!(self.active_snapshot())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reattach_observes_complete_unicode_segments_across_tool_and_thinking_boundaries() {
        let streams = ClassicStreamRegistry::new();
        let token = CancellationToken::new();
        streams
            .register_stream("s", "c", "m", token.clone())
            .unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for _ in 0..128 {
                    let snapshot = streams.reattach(Some("s"), None);
                    let text = snapshot["segments"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|seg| seg["type"] == "text")
                        .map(|seg| seg["content"].as_str().unwrap())
                        .collect::<String>();
                    assert_eq!(text, snapshot["accumulatedText"]);
                }
            });
            for _ in 0..128 {
                streams.append_text_delta("s", "海🌊");
            }
        });
        streams.append_thinking_delta("s", "一", "analysis");
        streams.append_thinking_delta("s", "二", "analysis");
        streams.append_thinking_delta("s", "三", "summary");
        streams.record_tool_prepared("s", "call", "tool", "Tool", &json!({}));
        streams.append_text_delta("s", "尾");
        assert!(streams.abort_stream("s").is_some());
        assert!(token.is_cancelled());
        streams.finish_stream("s", "aborted", true, None, None);
        streams.append_text_delta("s", "late");
        let snapshot = streams.reattach(Some("s"), None);
        let segments = &snapshot["segments"];
        assert_eq!(segments.as_array().unwrap().len(), 5);
        assert_eq!(segments[0]["content"], "海🌊".repeat(128));
        assert_eq!(segments[1]["content"], "一二");
        assert_eq!(segments[2]["content"], "三");
        assert!(segments[3]["result"].is_string());
        assert_eq!(segments[4]["content"], "尾");
        assert_eq!(snapshot["terminalStatus"], "aborted");
        assert_eq!(snapshot["accumulatedThinking"], "一二三");
    }

    #[test]
    fn stream_registry_enforces_utf8_safe_memory_bounds_and_deduplicates_tools() {
        let streams = ClassicStreamRegistry::with_limits(16, 12);
        let token = CancellationToken::new();
        streams.register_stream("s", "c", "m", token).unwrap();
        // Multi-byte Chinese + Emoji split right across the 16-byte text limit.
        let r1 = streams.append_text_delta("s", "清理缓存🚀");
        assert!(r1.is_some());
        let r2 = streams.append_text_delta("s", "✨继续输出超限内容");
        assert!(r2.is_some());
        // Further deltas after cap are dropped cleanly.
        assert!(streams.append_text_delta("s", "更多内容").is_none());

        let t1 = streams.append_thinking_delta("s", "思考🔍", "reasoning");
        assert!(t1.is_some());
        let t2 = streams.append_thinking_delta("s", "继续分析步骤", "reasoning");
        assert!(t2.is_some());
        assert!(
            streams
                .append_thinking_delta("s", "忽略", "reasoning")
                .is_none()
        );

        // Duplicate toolCallId updates in place instead of duplicating segments.
        let s1 = streams.record_tool_prepared(
            "s",
            "call-1",
            "codex.commandExecution",
            "codex.commandExecution",
            &json!({}),
        );
        let s2 = streams.record_tool_prepared(
            "s",
            "call-1",
            "codex.commandExecution",
            "codex.commandExecution",
            &json!({"summary":"df -h"}),
        );
        assert_eq!(s1, s2);
        streams.record_tool_settled("s", "call-1", "{\"status\":\"completed\"}");
        streams.record_tool_settled("s", "call-1", "{\"status\":\"success\",\"exitCode\":0}");

        let snapshot = streams.reattach(Some("s"), None);
        let text = snapshot["accumulatedText"].as_str().unwrap();
        assert!(!text.contains('\u{FFFD}'));
        assert!(text.contains("清理缓存🚀"));
        assert!(text.contains("Stream preview truncated"));
        let thinking = snapshot["accumulatedThinking"].as_str().unwrap();
        assert!(!thinking.contains('\u{FFFD}'));
        assert!(thinking.contains("思考🔍"));
        assert!(thinking.contains("Stream preview truncated"));
        let segs = snapshot["segments"].as_array().unwrap();
        let tool_segs: Vec<&Value> = segs.iter().filter(|s| s["type"] == "tool-call").collect();
        assert_eq!(tool_segs.len(), 1);
        assert_eq!(tool_segs[0]["args"]["summary"], "df -h");
        assert!(
            tool_segs[0]["result"]
                .as_str()
                .unwrap()
                .contains("\"exitCode\":0")
        );
    }
}

#[cfg(test)]
mod r41_stream_identity_tests {
    use super::*;
    #[test]
    fn reattach_preserves_stable_message_id_turn_id_created_at_and_failure() {
        let reg = ClassicStreamRegistry::new();
        let cancel = CancellationToken::new();
        reg.register_stream("worker-s1", "conv-1", "external-worker-a1", cancel)
            .unwrap();
        reg.set_stream_identity("worker-s1", Some("external-worker-a1"), Some("turn-69"));
        reg.set_stream_failure(
            "worker-s1",
            Some(json!({"code":"CANCELLED","causeCode":"CANCELLED"})),
        );
        reg.finish_stream("worker-s1", "aborted", true, None, None);
        let snap = reg.reattach(Some("worker-s1"), Some("conv-1"));
        assert_eq!(snap["assistantMessageId"], "external-worker-a1");
        assert_eq!(snap["turnId"], "turn-69");
        assert!(snap["createdAt"].as_i64().is_some());
        assert_eq!(snap["streamFailure"]["code"], "CANCELLED");
    }
}

#[cfg(test)]
#[test]
fn r46_worker_timing_reconnects_only_to_its_live_stream() {
    use peer_contract::{reply_trace::WorkerTiming, responses::ClassicChatReattachResult};
    use peer_runtime::conversation_host::WorkerToolTime;
    let registry = ClassicStreamRegistry::new();
    for id in ["one", "two"] {
        registry
            .register_stream(id, id, id, CancellationToken::new())
            .unwrap();
    }
    registry.record_tool_prepared("one", "a", "read", "read", &json!({}));
    registry.record_tool_settled("one", "a", "ok");
    let mut clock = WorkerTiming {
        started_at_ms: 10,
        ended_at_ms: None,
        model_spans: vec![],
    };
    registry.record_worker_timing(
        "one",
        clock.clone(),
        Some(WorkerToolTime {
            call_id: "a".into(),
            started_at_ms: Some(20),
            ended_at_ms: Some(90),
        }),
    );
    let live = registry.reattach(Some("one"), None);
    let decoded: ClassicChatReattachResult = serde_json::from_value(live.clone()).unwrap();
    assert_eq!(decoded.worker_timing, Some(clock.clone()));
    let tool = &decoded.segments.unwrap()[0];
    assert_eq!(
        (tool.started_at_ms, tool.ended_at_ms, tool.duration_ms),
        (Some(20), Some(90), Some(70))
    );
    assert!(
        registry
            .reattach(Some("two"), None)
            .get("workerTiming")
            .is_none()
    );
    clock.ended_at_ms = Some(120);
    registry.record_worker_timing("one", clock.clone(), None);
    registry.finish_stream("one", "done", false, None, None);
    let closed = registry.reattach(Some("one"), None);
    assert!(closed["streamRevision"].as_u64() > live["streamRevision"].as_u64());
    assert_eq!(closed["workerTiming"]["endedAtMs"], 120);
    clock.ended_at_ms = None;
    registry.record_worker_timing("one", clock, None);
    assert_eq!(closed, registry.reattach(Some("one"), None));
}

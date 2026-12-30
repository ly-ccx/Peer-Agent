//! Unified streaming transcript builder and bounded overflow report accumulator
//! shared across built-in and external worker execution paths (ADR 164 Wave C,
//! ADR 167 D7/D8).
use super::*;
use crate::runner::external_model_trace::{ExternalModelTrace, OutputVisibility};
use peer_protocol::reply_trace::WorkerTiming;
use peer_protocol::runtime_harness::RuntimeFrozenIdentity;
use peer_runtime::{conversation_host::WorkerToolTime, harness::worker::WorkerClockEvent};
use std::collections::VecDeque;

impl SessionSupervisor {
    /// Enrich only a window that the conversation store already admitted. No
    /// checkpoint, user content or inferred model interval is copied to the row.
    pub fn project_worker_history_times(home: &Path, page: &mut Value) {
        let meta = &page["meta"];
        if meta["role"] != "work_session" {
            return;
        }
        let (Some(ws), Some(cid)) = (meta["workspaceId"].as_str(), meta["id"].as_str()) else {
            return;
        };
        let session = meta["delegation"]["sessionId"].as_str().unwrap_or(cid);
        let Some(rows) = page["window"].as_array() else {
            return;
        };
        let mut old = Vec::new();
        for (index, row) in rows.iter().enumerate() {
            if row["role"] != "assistant"
                || !row["workerTiming"].is_null()
                || row["live"] == true
                || !row["segments"].is_array()
            {
                continue;
            }
            let identity = &row["runtimeIdentity"];
            let Some(attempt) = identity["attemptId"].as_str().filter(|v| !v.is_empty()) else {
                continue;
            };
            if row["turnId"] == identity["turnId"]
                && row["id"] == format!("external-worker-{attempt}")
            {
                old.push((index, identity.clone()));
                if old.len() > 100 {
                    return;
                }
            }
        }
        if old.is_empty() {
            return;
        }
        let (indexes, identities): (Vec<_>, Vec<_>) = old.into_iter().unzip();
        let query =
            peer_store::matter::MatterQuery::historical_worker_intervals(session, cid, identities);
        let Ok(bounds) = super::checkpoint::worker_store(home).require(ws, query) else {
            return;
        };
        for (index, interval) in indexes.into_iter().zip(bounds) {
            if let Some((started_at_ms, end)) = interval {
                page["window"][index]["workerTiming"] = json!(WorkerTiming {
                    started_at_ms,
                    ended_at_ms: Some(end),
                    model_spans: vec![]
                });
            }
        }
    }
}

pub(super) enum WorkerStreamEvent {
    Timing(WorkerTiming, Option<WorkerToolTime>),
    Text(String),
    Thinking(String),
    ToolPrepared {
        id: String,
        tool: String,
        args: Value,
    },
    ToolSettled {
        id: String,
        result: Value,
    },
}

const MAX_TRANSCRIPT_TEXT_BYTES: usize = 2 * 1024 * 1024;
const MAX_TRANSCRIPT_THINKING_BYTES: usize = 1024 * 1024;
const MAX_TRANSCRIPT_SEGMENTS: usize = 1024;
const TRANSCRIPT_TRUNCATION_MARKER: &str = "\n… [实时预览已达上限 / Stream preview truncated]";

pub(super) struct ExternalTranscriptBuilder {
    run_start: Option<i64>,
    trace: ExternalModelTrace,
    text: String,
    thinking_bytes: usize,
    text_truncated: bool,
    thinking_truncated: bool,
    segments: Vec<Value>,
}

impl ExternalTranscriptBuilder {
    pub(super) fn new(run_start: Option<i64>) -> Self {
        Self {
            run_start,
            trace: ExternalModelTrace::default(),
            text: String::new(),
            thinking_bytes: 0,
            text_truncated: false,
            thinking_truncated: false,
            segments: Vec::new(),
        }
    }

    pub(super) fn clock(&mut self, event: WorkerClockEvent) {
        let now = self.trace.now_ms();
        match event {
            WorkerClockEvent::Dispatched if self.trace.dispatched_at().is_none() => {
                self.trace.dispatch();
            }
            WorkerClockEvent::Dispatched => {}
            WorkerClockEvent::ApprovalStarted => self.trace.approval_started(now),
            WorkerClockEvent::ApprovalFinished => self.trace.approval_finished(now),
            WorkerClockEvent::Settled => self.trace.settle(now),
        }
    }

    fn timing(&self) -> Option<WorkerTiming> {
        let dispatch = self.trace.dispatched_at()?;
        Some(WorkerTiming {
            started_at_ms: self
                .run_start
                .filter(|t| *t > 0 && *t <= dispatch)
                .unwrap_or(dispatch),
            ended_at_ms: self.trace.bounds().map(|(_, end)| end),
            model_spans: self.trace.live_spans(),
        })
    }

    pub(super) fn publish_clock(
        &self,
        tx: &tokio::sync::mpsc::UnboundedSender<WorkerStreamEvent>,
        call: Option<&str>,
    ) {
        if let Some(timing) = self.timing() {
            let tool = call.and_then(|id| {
                let seg = self.segments.iter().rev().find(|seg| {
                    seg["type"] == "tool-call" && seg["toolCallId"].as_str() == Some(id)
                })?;
                Some(WorkerToolTime {
                    call_id: id.to_owned(),
                    started_at_ms: seg["startedAtMs"].as_i64(),
                    ended_at_ms: seg["endedAtMs"].as_i64(),
                })
            });
            let _ = tx.send(WorkerStreamEvent::Timing(timing, tool));
        }
    }

    pub(super) fn push_text(&mut self, delta: &str) {
        self.trace.observe_output(OutputVisibility::Public, delta);
        if delta.is_empty() || self.text_truncated {
            return;
        }
        let can_extend = self.segments.last().is_some_and(|seg| {
            seg["type"] == "text" && seg.get("content").is_some_and(Value::is_string)
        });
        if !can_extend && self.segments.len() >= MAX_TRANSCRIPT_SEGMENTS {
            self.text_truncated = true;
            return;
        }
        let remaining = MAX_TRANSCRIPT_TEXT_BYTES.saturating_sub(self.text.len());
        let accepted = if delta.len() <= remaining {
            delta.to_owned()
        } else {
            self.text_truncated = true;
            format!(
                "{}{TRANSCRIPT_TRUNCATION_MARKER}",
                crate::runner::clip_utf8_bytes(delta, remaining)
            )
        };
        self.text.push_str(&accepted);
        if let Some(last) = self.segments.last_mut()
            && last["type"] == "text"
            && let Some(Value::String(content)) = last.get_mut("content")
        {
            content.push_str(&accepted);
        } else {
            self.segments
                .push(json!({ "type": "text", "content": accepted }));
        }
    }

    pub(super) fn push_thinking(&mut self, delta: &str) {
        self.trace.observe_output(OutputVisibility::Private, delta);
        if delta.is_empty() || self.thinking_truncated {
            return;
        }
        let can_extend = self.segments.last().is_some_and(|seg| {
            seg["type"] == "thinking"
                && seg["kind"].as_str() == Some("reasoning")
                && seg.get("content").is_some_and(Value::is_string)
        });
        if !can_extend && self.segments.len() >= MAX_TRANSCRIPT_SEGMENTS {
            self.thinking_truncated = true;
            return;
        }
        let remaining = MAX_TRANSCRIPT_THINKING_BYTES.saturating_sub(self.thinking_bytes);
        let accepted = if delta.len() <= remaining {
            delta.to_owned()
        } else {
            self.thinking_truncated = true;
            format!(
                "{}{TRANSCRIPT_TRUNCATION_MARKER}",
                crate::runner::clip_utf8_bytes(delta, remaining)
            )
        };
        self.thinking_bytes = self.thinking_bytes.saturating_add(accepted.len());
        if let Some(last) = self.segments.last_mut()
            && last["type"] == "thinking"
            && last["kind"].as_str() == Some("reasoning")
            && let Some(Value::String(content)) = last.get_mut("content")
        {
            content.push_str(&accepted);
        } else {
            self.segments
                .push(json!({ "type": "thinking", "content": accepted, "kind": "reasoning" }));
        }
    }

    pub(super) fn tool_prepared(
        &mut self,
        call_id: &str,
        tool: &str,
        args: &Value,
        observed_start: bool,
    ) {
        if let Some(existing) =
            self.segments.iter_mut().rev().find(|seg| {
                seg["type"] == "tool-call" && seg["toolCallId"].as_str() == Some(call_id)
            })
        {
            if args.as_object().is_some_and(|map| !map.is_empty()) {
                existing["args"] = args.clone();
            }
            return;
        }
        if self.segments.len() >= MAX_TRANSCRIPT_SEGMENTS {
            return;
        }
        let start = observed_start.then(|| self.trace.now_ms());
        if let Some(start) = start {
            self.trace.tool_started(call_id, start);
        }
        self.segments.push(json!({
            "type": "tool-call",
            "tool": tool,
            "displayName": tool,
            "args": args,
            "toolCallId": call_id,
            "startedAtMs": start,
        }));
    }

    pub(super) fn tool_settled(&mut self, call_id: &str, result: &Value) {
        let serialized = serde_json::to_string(result).unwrap_or_else(|_| "{}".to_owned());
        let clipped = crate::runner::clip_utf8_bytes(&serialized, 16 * 1024);
        let ended_at = self.trace.now_ms();
        if let Some(seg) =
            self.segments.iter_mut().rev().find(|seg| {
                seg["type"] == "tool-call" && seg["toolCallId"].as_str() == Some(call_id)
            })
        {
            seg["result"] = json!(clipped);
            // A later ToolFact can enrich a result but never extend its time.
            if seg["endedAtMs"].is_number() {
                return;
            }
            self.trace.tool_finished(call_id, ended_at);
            seg["endedAtMs"] = json!(ended_at);
            if let Some(start) = seg["startedAtMs"].as_i64() {
                seg["durationMs"] = json!((ended_at - start).max(0));
            }
        }
    }

    /// A transcript is a record of the worker's output. It does not grant
    /// delivery, verification or acceptance. Keep the exact message (including
    /// its timestamp) across an interrupted local index publication.
    pub(super) fn persist(
        &self,
        store: &ConversationStore,
        session: &str,
        identity: &RuntimeFrozenIdentity,
        interrupted_note: Option<&str>,
        failure_code: Option<&str>,
    ) -> Result<bool, ProjectError> {
        let Some(msg) = self.to_assistant_message(identity, interrupted_note, failure_code) else {
            return Ok(false);
        };
        let at = msg["createdAt"].as_str().unwrap_or_default();
        let append = || store.append_message_idempotent(session, &msg, at, None);
        append()
            .or_else(|_| append())
            .map(|_| true)
            .map_err(|_| ProjectError::code("worker_transcript_unconfirmed"))
    }

    pub(super) fn to_assistant_message(
        &self,
        frozen: &RuntimeFrozenIdentity,
        interrupted_note: Option<&str>,
        failure_code: Option<&str>,
    ) -> Option<Value> {
        if self.segments.is_empty() && self.text.is_empty() {
            return None;
        }
        let mut segments = self.segments.clone();
        if let Some(note) = interrupted_note {
            for seg in &mut segments {
                if seg["type"] == "tool-call" && seg.get("result").is_none() {
                    seg["result"] = json!(note);
                }
            }
        }
        let at = now_iso();
        let mut msg = json!({
            "id": format!("external-worker-{}", frozen.attempt_id),
            "role": "assistant",
            "content": self.text,
            "segments": segments,
            "turnId": frozen.turn_id,
            "runtimeIdentity": frozen,
            "createdAt": at,
        });
        if let Some(timing) = self.timing() {
            msg["workerTiming"] = json!(timing);
        }
        if interrupted_note.is_some() || failure_code.is_some() {
            msg["interrupted"] = json!(true);
            if let Some(code) = failure_code.filter(|c| !c.trim().is_empty()) {
                msg["streamFailure"] = json!({
                    "code": code,
                    "causeCode": code,
                });
            }
        }
        Some(msg)
    }
}

pub(super) async fn drain_worker_stream(
    mut rx: tokio::sync::mpsc::UnboundedReceiver<WorkerStreamEvent>,
    mut output: Option<&mut dyn peer_runtime::conversation_host::ConversationOutput>,
) {
    use peer_runtime::conversation_host::ConversationEvent;
    while let Some(event) = rx.recv().await {
        if let Some(out) = output.as_deref_mut() {
            match event {
                WorkerStreamEvent::Timing(timing, tool) => out.worker_timing(timing, tool),
                WorkerStreamEvent::Text(delta) => {
                    let _ = out.publish(ConversationEvent::AssistantDelta(&delta)).await;
                }
                WorkerStreamEvent::Thinking(delta) => {
                    let _ = out.publish(ConversationEvent::ThinkingDelta(&delta)).await;
                }
                WorkerStreamEvent::ToolPrepared { id, tool, args } => {
                    let _ = out
                        .publish(ConversationEvent::ToolPrepared {
                            call_id: &id,
                            tool: &tool,
                            arguments: &args,
                        })
                        .await;
                }
                WorkerStreamEvent::ToolSettled { id, result } => {
                    let _ = out
                        .publish(ConversationEvent::ToolSettled {
                            call_id: &id,
                            result: &result,
                            evidence_ref: None,
                        })
                        .await;
                }
            }
        }
    }
}

pub(crate) struct FinalizedExternalReport {
    pub(crate) body: String,
    pub(crate) total_bytes: u64,
    pub(crate) overflowed: bool,
    pub(crate) written_overflow: Option<peer_store::WrittenOverflowArtifact>,
}

/// Bounded streaming accumulator for worker output (ADR 164 Wave C).
/// Keeps up to `max_report_bytes` directly in memory; once exceeded, freezes a
/// 60% UTF-8 head, maintains a rolling 35% UTF-8 tail, and streams raw output
/// into a managed read-only overflow artifact file.
pub(crate) struct ExternalReportAccumulator {
    data_home: PathBuf,
    matter_id: Option<String>,
    run_id: String,
    epoch: u64,
    max_report_bytes: usize,
    head_budget: usize,
    tail_budget: usize,
    total_bytes: u64,
    overflowed: bool,
    raw_buffer: String,
    head: String,
    tail_ring: VecDeque<u8>,
    overflow_writer: Option<peer_store::OverflowArtifactWriter>,
}

impl ExternalReportAccumulator {
    pub(crate) fn new(
        data_home: &Path,
        matter_id: Option<&str>,
        run_id: &str,
        epoch: u64,
        max_report_bytes: usize,
    ) -> Self {
        let head_budget = (max_report_bytes * 60) / 100;
        let tail_budget = (max_report_bytes * 35) / 100;
        Self {
            data_home: data_home.to_path_buf(),
            matter_id: matter_id.map(str::to_owned),
            run_id: run_id.to_owned(),
            epoch,
            max_report_bytes,
            head_budget,
            tail_budget,
            total_bytes: 0,
            overflowed: false,
            raw_buffer: String::new(),
            head: String::new(),
            tail_ring: VecDeque::new(),
            overflow_writer: None,
        }
    }

    pub(crate) fn push(&mut self, chunk: &str) {
        if chunk.is_empty() {
            return;
        }
        self.total_bytes = self.total_bytes.saturating_add(chunk.len() as u64);
        if !self.overflowed {
            if self.raw_buffer.len().saturating_add(chunk.len()) <= self.max_report_bytes {
                self.raw_buffer.push_str(chunk);
                return;
            }
            self.overflowed = true;
            if let Some(matter) = self.matter_id.as_deref()
                && let Ok(mut writer) = peer_store::MatterFiles::new(&self.data_home)
                    .open_run_overflow_writer(matter, &self.run_id, self.epoch)
                && writer.write_chunk(self.raw_buffer.as_bytes()).is_ok()
                && writer.write_chunk(chunk.as_bytes()).is_ok()
            {
                self.overflow_writer = Some(writer);
            }
            let raw = std::mem::take(&mut self.raw_buffer);
            if raw.len() >= self.head_budget {
                self.head = crate::runner::clip_utf8_bytes(&raw, self.head_budget).to_owned();
            } else {
                self.head = raw.clone();
                let remaining = self.head_budget.saturating_sub(self.head.len());
                self.head
                    .push_str(crate::runner::clip_utf8_bytes(chunk, remaining));
            }
            self.push_tail_bytes(raw.as_bytes());
            self.push_tail_bytes(chunk.as_bytes());
            return;
        }
        if let Some(writer) = self.overflow_writer.as_mut()
            && writer.write_chunk(chunk.as_bytes()).is_err()
        {
            self.overflow_writer = None;
        }
        self.push_tail_bytes(chunk.as_bytes());
    }

    fn push_tail_bytes(&mut self, bytes: &[u8]) {
        let cap = self.tail_budget.saturating_add(4);
        if cap == 0 || bytes.is_empty() {
            return;
        }
        if bytes.len() >= cap {
            self.tail_ring.clear();
            self.tail_ring.extend(&bytes[bytes.len() - cap..]);
            return;
        }
        let overflow = self
            .tail_ring
            .len()
            .saturating_add(bytes.len())
            .saturating_sub(cap);
        if overflow > 0 {
            self.tail_ring.drain(..overflow);
        }
        self.tail_ring.extend(bytes);
    }

    pub(super) fn live_preview_text(&self) -> &str {
        if self.overflowed {
            &self.head
        } else {
            &self.raw_buffer
        }
    }

    pub(crate) fn finalize(mut self) -> FinalizedExternalReport {
        if !self.overflowed {
            return FinalizedExternalReport {
                body: self.raw_buffer,
                total_bytes: self.total_bytes,
                overflowed: false,
                written_overflow: None,
            };
        }
        let written_overflow = self
            .overflow_writer
            .take()
            .and_then(|writer| writer.finish().ok());
        let mut tail = utf8_tail_from_ring(&self.tail_ring, self.tail_budget);
        let omitted_bytes = self
            .total_bytes
            .saturating_sub((self.head.len() + tail.len()) as u64);
        let separator = format!(
            "\n\n---\n\n> [报告超限已截断 / Report Truncated: total {total} bytes, omitted ~{omitted} bytes; 完整原始输出已保存至受管只读溢出附件 / Full raw output preserved in managed read-only overflow artifact.]\n\n---\n\n",
            total = self.total_bytes,
            omitted = omitted_bytes,
        );
        let max_combined = self.max_report_bytes.saturating_sub(separator.len());
        if self.head.len().saturating_add(tail.len()) > max_combined {
            let allowed_tail = max_combined.saturating_sub(self.head.len());
            tail = utf8_tail_from_ring(&self.tail_ring, allowed_tail);
        }
        if self.head.len().saturating_add(tail.len()) > max_combined {
            self.head = crate::runner::clip_utf8_bytes(&self.head, max_combined).to_owned();
            tail.clear();
        }
        let body = format!("{}{separator}{tail}", self.head);
        FinalizedExternalReport {
            body,
            total_bytes: self.total_bytes,
            overflowed: true,
            written_overflow,
        }
    }
}

fn utf8_tail_from_ring(ring: &VecDeque<u8>, max_bytes: usize) -> String {
    if max_bytes == 0 || ring.is_empty() {
        return String::new();
    }
    let raw: Vec<u8> = ring.iter().copied().collect();
    let mut start = raw.len().saturating_sub(max_bytes);
    while start < raw.len() {
        if let Ok(valid) = std::str::from_utf8(&raw[start..]) {
            return valid.to_owned();
        }
        start += 1;
    }
    String::new()
}

#[cfg(test)]
mod timing_tests {
    use super::*;

    #[test]
    fn r46_worker_timing_body_free_and_immutable_on_replay() {
        let turn: RuntimeFrozenIdentity = serde_json::from_value(json!({
            "runRuntimeKind":"acp","runtimeInstanceId":"engine","runId":"run",
            "turnId":"turn","attemptId":"attempt"
        }))
        .unwrap();
        let mut b = ExternalTranscriptBuilder::new(Some(1000));
        assert!(b.timing().is_none());
        b.clock(WorkerClockEvent::Dispatched);
        b.push_text("public");
        b.push_thinking("hidden");
        b.tool_prepared("a", "read", &json!({}), true);
        b.clock(WorkerClockEvent::ApprovalStarted);
        b.tool_prepared("b", "read", &json!({}), true);
        b.tool_settled("b", &json!("ok"));
        b.tool_settled("a", &json!("ok"));
        let timer = |b: &ExternalTranscriptBuilder| {
            b.segments
                .iter()
                .find(|seg| seg["toolCallId"] == "b")
                .unwrap()["endedAtMs"]
                .as_i64()
                .unwrap()
        };
        let end = timer(&b);
        assert_eq!(b.timing().unwrap().model_spans.len(), 1);
        b.clock(WorkerClockEvent::ApprovalFinished);
        assert!(b.timing().unwrap().model_spans.last().unwrap().in_progress);
        b.push_text("done");
        b.tool_settled("b", &json!({"summary":"new detail"}));
        assert_eq!(timer(&b), end);
        b.clock(WorkerClockEvent::Settled);
        let clock = b.timing().unwrap();
        assert_eq!(clock.started_at_ms, 1000);
        assert!(clock.ended_at_ms.is_some());
        assert_eq!(clock.model_spans.len(), 2);
        assert!(
            clock
                .model_spans
                .iter()
                .all(|s| s.text.is_none() && !s.in_progress && s.ended_at_ms.is_some())
        );
        let m = b
            .to_assistant_message(&turn, Some("stopped"), Some("interrupted"))
            .unwrap();
        assert_eq!(m["workerTiming"], json!(clock));
        assert_eq!(m["interrupted"], true);
        b.clock(WorkerClockEvent::Settled);
        assert_eq!(clock, b.timing().unwrap());
        b.tool_prepared("only-end", "read", &json!({}), false);
        b.tool_settled("only-end", &json!("ok"));
        assert!(b.segments.last().unwrap()["durationMs"].is_null());
    }
}

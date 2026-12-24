use super::{ProjectAgentActivity, RpcPeer};
use peer_runtime::CancellationToken;
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::mpsc;

type Key = (String, String, String);
type Event = (ProjectAgentActivity, String);
const MAX_KEYS: usize = 128;
const MAX_BYTES: usize = 8 * 1024 * 1024;

#[derive(Default)]
struct Mailbox {
    display: VecDeque<(Key, usize, Event)>,
    reliable: VecDeque<Event>,
    revisions: HashMap<Key, (u64, bool, u64, String)>,
    usage: HashMap<Key, peer_protocol::UsageAmounts>,
    last_sent_text: HashMap<Key, (u64, String)>,
    sequence: u64,
    bytes: usize,
    dropped: u64,
}

fn weight(v: &serde_json::Value) -> usize {
    use serde_json::Value::*;
    64 + match v {
        String(s) => s.capacity(),
        Array(a) => a.iter().map(weight).sum(),
        Object(o) => o.iter().map(|(k, v)| 64 + k.capacity() + weight(v)).sum(),
        _ => 0,
    }
}

impl Mailbox {
    fn push(&mut self, act: ProjectAgentActivity, status: String, bytes: usize) -> bool {
        let key = (
            act.workspace_id.clone(),
            act.conversation_id.clone(),
            act.turn_id.clone(),
        );
        let terminal = act.finished_at.is_some()
            || matches!(
                act.phase.as_str(),
                "done" | "error" | "stopped" | "disposed" | "cancelled" | "canceled"
            );
        // A phase edge (e.g. responding before a permission prompt) is observable even
        // when both callbacks run synchronously in one turn of the executor.
        let usage_changed = act
            .usage
            .as_ref()
            .is_some_and(|u| self.usage.get(&key) != Some(u));
        let immediate = usage_changed
            || terminal
            || self
                .revisions
                .get(&key)
                .is_some_and(|entry| entry.3 != act.phase)
            || matches!(
                act.phase.as_str(),
                "awaiting_permission" | "settling" | "idle"
            );
        if self
            .revisions
            .get(&key)
            .is_some_and(|&(rev, ended, _, _)| rev >= act.revision || (ended && !terminal))
        {
            return false;
        }
        if terminal {
            self.usage.remove(&key);
        } else if usage_changed && let Some(amounts) = &act.usage {
            if self.usage.len() >= MAX_KEYS {
                self.usage.clear();
            }
            self.usage.insert(key.clone(), amounts.clone());
        }
        self.sequence += 1;
        self.revisions.insert(
            key.clone(),
            (act.revision, terminal, self.sequence, act.phase.clone()),
        );
        if self.revisions.len() > MAX_KEYS * 4 {
            self.revisions
                .retain(|_, (_, _, seq, _)| self.sequence - *seq < (MAX_KEYS * 2) as u64);
        }
        let idle = self.display.is_empty();
        if let Some(i) = self.display.iter().position(|(k, _, _)| k == &key) {
            self.bytes -= self.display.remove(i).unwrap().1;
        }
        if immediate {
            self.reliable.push_back((act, status));
        } else if bytes > MAX_BYTES {
            self.dropped += 1;
        } else {
            while self.display.len() >= MAX_KEYS || self.bytes + bytes > MAX_BYTES {
                self.bytes -= self.display.pop_front().unwrap().1;
                self.dropped += 1;
            }
            self.bytes += bytes;
            self.display.push_back((key, bytes, (act, status)));
        }
        immediate || idle
    }
}

#[derive(Clone)]
pub(super) struct Forwarder {
    pending: Arc<Mutex<Mailbox>>,
    wake: mpsc::Sender<()>,
}

impl Forwarder {
    pub(super) fn new() -> (Self, mpsc::Receiver<()>) {
        let (wake, rx) = mpsc::channel(1);
        (
            Self {
                pending: Default::default(),
                wake,
            },
            rx,
        )
    }
    pub(super) fn submit(&self, act: ProjectAgentActivity, status: String) {
        // Account nested JSON outside the lock. Trace metadata is uncommon but can be large.
        let bytes = 1024
            + act.reply_text.capacity()
            + act.segments.iter().map(weight).sum::<usize>()
            + act
                .reply_to
                .iter()
                .map(|s| s.capacity() + 32)
                .sum::<usize>()
            + 2 * (act.workspace_id.len() + act.conversation_id.len() + act.turn_id.len())
            + act
                .model_spans
                .iter()
                .map(|span| 128 + span.text.as_ref().map_or(0, String::capacity))
                .sum::<usize>()
            + act.prior_work_trace.as_ref().map_or(0, |trace| {
                trace.started_at.len() + trace.previous_turn_id.as_ref().map_or(0, String::capacity)
            })
            + act.work_id.as_ref().map_or(0, String::capacity)
            + act.phase.len()
            + status.len();
        if self.pending.lock().unwrap().push(act, status, bytes) {
            let _ = self.wake.try_send(());
        }
    }
    pub(super) async fn run(
        self,
        mut rx: mpsc::Receiver<()>,
        peer: RpcPeer,
        cancel: CancellationToken,
    ) {
        let mut deadline = tokio::time::Instant::now();
        loop {
            let has_display = !self.pending.lock().unwrap().display.is_empty();
            let mut count = tokio::select! {
                _ = cancel.cancelled() => break,
                _ = rx.recv() => 0,
                _ = tokio::time::sleep_until(deadline), if has_display => {
                    deadline = tokio::time::Instant::now()+Duration::from_millis(8);
                    self.pending.lock().unwrap().display.len()
                }
            };
            loop {
                let (next, delta_meta) = {
                    let mut q = self.pending.lock().unwrap();
                    let popped = q.reliable.pop_front().or_else(|| {
                        if count == 0 {
                            return None;
                        }
                        count -= 1;
                        let (_, size, event) = q.display.pop_front()?;
                        q.bytes -= size;
                        Some(event)
                    });
                    if let Some((ref act, _)) = popped {
                        let key = (
                            act.workspace_id.clone(),
                            act.conversation_id.clone(),
                            act.turn_id.clone(),
                        );
                        let meta = if let Some((prev_seq, prev_text)) = q.last_sent_text.get(&key) {
                            if act.reply_text.starts_with(prev_text.as_str()) {
                                let seq = prev_seq.saturating_add(1);
                                let delta = act.reply_text[prev_text.len()..].to_owned();
                                let base_len = prev_text.len();
                                Some((seq, base_len, delta))
                            } else {
                                None
                            }
                        } else {
                            Some((1, 0, act.reply_text.clone()))
                        };
                        let terminal = act.finished_at.is_some()
                            || matches!(
                                act.phase.as_str(),
                                "done"
                                    | "error"
                                    | "stopped"
                                    | "disposed"
                                    | "cancelled"
                                    | "canceled"
                            );
                        if terminal {
                            q.last_sent_text.remove(&key);
                        } else if let Some((seq, _, _)) = &meta {
                            if q.last_sent_text.len() >= MAX_KEYS * 2 {
                                q.last_sent_text.clear();
                            }
                            q.last_sent_text.insert(key, (*seq, act.reply_text.clone()));
                        }
                        (popped, meta)
                    } else {
                        (None, None)
                    }
                };
                let Some((act, status)) = next else { break };
                // Only runtime trace segments enter through the legacy JSON seam.
                let Some(segments) =
                    crate::server::event_record(serde_json::Value::Array(act.segments))
                else {
                    continue;
                };
                let (seq, reply_text_base_len, text_delta) = match delta_meta {
                    Some((seq, base_len, delta)) => (Some(seq), Some(base_len), Some(delta)),
                    None => (None, None, None),
                };
                let elapsed_ms = chrono::DateTime::parse_from_rfc3339(&act.started_at)
                    .ok()
                    .map(|start| {
                        let end = act
                            .finished_at
                            .as_deref()
                            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                            .map(|t| t.timestamp_millis())
                            .unwrap_or_else(|| chrono::Utc::now().timestamp_millis());
                        (end - start.timestamp_millis()).max(0)
                    });
                let activity = peer_contract::events::Activity {
                    runtime_context_usage: act.runtime_context_usage.map(|c| {
                        peer_contract::events::ContextUsageWire {
                            used: Some(c.used),
                            size: c.size,
                            input_tokens: None,
                            output_tokens: None,
                            cache_read_tokens: None,
                            cached_read_tokens: None,
                            cached_input_tokens: None,
                        }
                    }),
                    reported_usage: act.reported_usage.and_then(crate::server::event_record),
                    usage: act
                        .usage
                        .map(|u| peer_contract::events::UsageTelemetryWire {
                            input_tokens: Some(u.input_tokens),
                            output_tokens: Some(u.output_tokens),
                            cache_read_tokens: Some(u.cache_read_tokens),
                            cached_read_tokens: None,
                            cached_input_tokens: None,
                            cache_write_tokens: Some(u.cache_write_tokens),
                            cached_write_tokens: None,
                            estimated_cost: None,
                            currency: None,
                            estimated_cost_usd: None,
                            cost_source: None,
                            cost_unavailable_reason: None,
                        }),
                    workspace_id: Some(act.workspace_id.clone()),
                    conversation_id: act.conversation_id,
                    turn_id: act.turn_id,
                    work_id: act.work_id,
                    revision: act.revision,
                    started_at: Some(act.started_at),
                    prior_work_trace: act.prior_work_trace,
                    finished_at: act.finished_at,
                    reply_to: act.reply_to,
                    phase: act.phase,
                    reply_text: act.reply_text,
                    segments: Some(segments),
                    model_spans: (!act.model_spans.is_empty()).then_some(act.model_spans),
                    seq,
                    reply_text_base_len,
                    text_delta,
                    elapsed_ms,
                    ..Default::default()
                };
                let params = peer_contract::events::ActivityEnvelope {
                    workspace_id: act.workspace_id,
                    activity,
                    status,
                };
                let _ = peer
                    .emit::<peer_contract::registry::ProjectBotActivity>(params)
                    .await;
                if cancel.is_cancelled() {
                    return;
                }
            }
        }
    }
}

#[test]
fn coalesces_before_wake_and_fences_terminal_revisions() {
    let (tx, rx) = Forwarder::new();
    let emit = |id: u64, revision: u64, phase: &str| {
        let event = serde_json::json!({
            "workspaceId":"ws","conversationId":id.to_string(),"turnId":"t","revision":revision,"phase":phase,
            "startedAt":"","replyTo":[],"replyText":"x".repeat(65536)
        });
        tx.submit(serde_json::from_value(event).unwrap(), "thinking".into());
    };
    for i in 0..2000 {
        emit(i / 4, i, "thinking");
    }
    for (i, phase) in ["awaiting_permission", "error", "disposed"]
        .iter()
        .enumerate()
    {
        emit(499, 2000 + i as u64, phase);
    }
    emit(499, 1999, "thinking");
    let q = tx.pending.lock().unwrap();
    assert!(q.bytes <= MAX_BYTES && q.display.len() <= MAX_KEYS && q.dropped > 0);
    assert!(q.display.iter().all(|(k, _, _)| k.1 != "499"));
    assert_eq!(rx.len(), 1);
    assert_eq!(q.reliable.len(), 3);
}

#[test]
fn activity_envelope_preserves_usage_and_context_telemetry() {
    let act: ProjectAgentActivity = serde_json::from_value(serde_json::json!({
        "workspaceId": "ws",
        "conversationId": "conv",
        "turnId": "t1",
        "revision": 2,
        "phase": "done",
        "startedAt": "2026-12-24T05:00:00Z",
        "finishedAt": "2026-12-24T05:00:01Z",
        "replyTo": ["u1"],
        "replyText": "ok",
        "runtimeContextUsage": { "used": 24, "size": 128000 },
        "usage": {
            "inputTokens": 10,
            "outputTokens": 8,
            "cacheReadTokens": 6,
            "cacheWriteTokens": 0,
            "totalTokens": 24
        },
        "reportedUsage": {
            "inputTokens": 10,
            "outputTokens": 8,
            "cacheReadTokens": 6,
            "costSource": "engine_reported"
        }
    }))
    .unwrap();
    let wire = peer_contract::events::Activity {
        runtime_context_usage: act.runtime_context_usage.map(|c| {
            peer_contract::events::ContextUsageWire {
                used: Some(c.used),
                size: c.size,
                input_tokens: None,
                output_tokens: None,
                cache_read_tokens: None,
                cached_read_tokens: None,
                cached_input_tokens: None,
            }
        }),
        reported_usage: act.reported_usage.and_then(crate::server::event_record),
        usage: act
            .usage
            .map(|u| peer_contract::events::UsageTelemetryWire {
                input_tokens: Some(u.input_tokens),
                output_tokens: Some(u.output_tokens),
                cache_read_tokens: Some(u.cache_read_tokens),
                cached_read_tokens: None,
                cached_input_tokens: None,
                cache_write_tokens: Some(u.cache_write_tokens),
                cached_write_tokens: None,
                estimated_cost: None,
                currency: None,
                estimated_cost_usd: None,
                cost_source: None,
                cost_unavailable_reason: None,
            }),
        workspace_id: Some(act.workspace_id),
        conversation_id: act.conversation_id,
        turn_id: act.turn_id,
        revision: act.revision,
        phase: act.phase,
        reply_text: act.reply_text,
        reply_to: act.reply_to,
        ..Default::default()
    };
    let encoded = serde_json::to_value(&wire).unwrap();
    assert_eq!(encoded["runtimeContextUsage"]["used"], 24);
    assert_eq!(encoded["runtimeContextUsage"]["size"], 128000);
    assert_eq!(encoded["usage"]["inputTokens"], 10);
    assert_eq!(encoded["usage"]["outputTokens"], 8);
    assert_eq!(encoded["usage"]["cacheReadTokens"], 6);
    assert_eq!(encoded["reportedUsage"]["costSource"], "engine_reported");
}

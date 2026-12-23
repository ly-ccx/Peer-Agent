#![forbid(unsafe_code)]
//! Lightweight monotonic Ordered Delta frames shared between `peer-core-rpc`
//! and `apps/desktop-nsh` (ADR 171 §2).
//!
//! Each frame carries only the affected entity delta (`~120–240 B` compact JSON)
//! and a strictly monotonic `seq`. Sequence gaps trigger automatic Replay/Reset
//! while keeping CLI/MCP JSON-RPC 100% backwards compatible.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderedDeltaEnvelope {
    #[serde(rename = "s")]
    pub seq: u64,
    #[serde(rename = "e")]
    pub event: OrderedDeltaEvent,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t")]
pub enum OrderedDeltaEvent {
    #[serde(rename = "m")]
    MatterUpsert {
        #[serde(rename = "w")]
        ws: String,
        #[serde(rename = "i")]
        matter_id: String,
        #[serde(rename = "r")]
        rev: u64,
        #[serde(rename = "st")]
        status: String,
        #[serde(rename = "g", skip_serializing_if = "is_false", default)]
        gate_open: bool,
        #[serde(rename = "a", skip_serializing_if = "Option::is_none", default)]
        active_run_id: Option<String>,
        #[serde(rename = "ts")]
        changed_at_ms: i64,
    },
    #[serde(rename = "g")]
    GateAnswered {
        #[serde(rename = "w")]
        ws: String,
        #[serde(rename = "i")]
        matter_id: String,
        #[serde(rename = "gi")]
        gate_id: String,
        #[serde(rename = "v")]
        version: u64,
    },
    #[serde(rename = "d")]
    MessageDelta {
        #[serde(rename = "w")]
        ws: String,
        #[serde(rename = "c")]
        conv_id: String,
        #[serde(rename = "i")]
        msg_id: String,
        #[serde(rename = "x")]
        text_delta: String,
    },
    #[serde(rename = "p")]
    RunProgress {
        #[serde(rename = "w")]
        ws: String,
        #[serde(rename = "i")]
        matter_id: String,
        #[serde(rename = "ri")]
        run_id: String,
        #[serde(rename = "k")]
        step: u64,
    },
    #[serde(rename = "rst")]
    Reset {
        #[serde(rename = "w")]
        ws: String,
    },
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl OrderedDeltaEnvelope {
    pub fn encode_json(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }

    pub fn decode_json(bytes: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(bytes)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApplyOutcome {
    Applied,
    IgnoredDuplicate,
    NeedsReplay {
        expected_seq: u64,
        received_seq: u64,
    },
}

/// Minimal normalized client-side state mirror driven solely by Ordered Delta.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OrderedDeltaState {
    pub last_seq: u64,
    pub matters: BTreeMap<String, OrderedMatterRow>,
    pub messages: BTreeMap<String, String>,
    pub run_steps: BTreeMap<String, u64>,
    pub answered_gates: BTreeMap<String, u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrderedMatterRow {
    pub ws: String,
    pub matter_id: String,
    pub rev: u64,
    pub status: String,
    pub gate_open: bool,
    pub active_run_id: Option<String>,
    pub changed_at_ms: i64,
}

impl OrderedDeltaState {
    pub fn apply(&mut self, env: &OrderedDeltaEnvelope) -> ApplyOutcome {
        if env.seq <= self.last_seq && !matches!(env.event, OrderedDeltaEvent::Reset { .. }) {
            return ApplyOutcome::IgnoredDuplicate;
        }
        if self.last_seq > 0
            && env.seq != self.last_seq + 1
            && !matches!(env.event, OrderedDeltaEvent::Reset { .. })
        {
            return ApplyOutcome::NeedsReplay {
                expected_seq: self.last_seq + 1,
                received_seq: env.seq,
            };
        }
        match &env.event {
            OrderedDeltaEvent::MatterUpsert {
                ws,
                matter_id,
                rev,
                status,
                gate_open,
                active_run_id,
                changed_at_ms,
            } => {
                self.matters.insert(
                    matter_id.clone(),
                    OrderedMatterRow {
                        ws: ws.clone(),
                        matter_id: matter_id.clone(),
                        rev: *rev,
                        status: status.clone(),
                        gate_open: *gate_open,
                        active_run_id: active_run_id.clone(),
                        changed_at_ms: *changed_at_ms,
                    },
                );
            }
            OrderedDeltaEvent::GateAnswered {
                matter_id,
                gate_id,
                version,
                ..
            } => {
                self.answered_gates.insert(gate_id.clone(), *version);
                if let Some(m) = self.matters.get_mut(matter_id) {
                    m.gate_open = false;
                }
            }
            OrderedDeltaEvent::MessageDelta {
                msg_id, text_delta, ..
            } => {
                self.messages
                    .entry(msg_id.clone())
                    .or_default()
                    .push_str(text_delta);
            }
            OrderedDeltaEvent::RunProgress { run_id, step, .. } => {
                let entry = self.run_steps.entry(run_id.clone()).or_default();
                *entry = (*entry).max(*step);
            }
            OrderedDeltaEvent::Reset { ws } => {
                self.matters.retain(|_, row| row.ws != *ws);
            }
        }
        self.last_seq = env.seq;
        ApplyOutcome::Applied
    }

    pub fn replay_from(&mut self, baseline: &OrderedDeltaState, missed: &[OrderedDeltaEnvelope]) {
        *self = baseline.clone();
        for env in missed {
            if env.seq > self.last_seq {
                let _ = self.apply(env);
            }
        }
    }
}

//! Numeric timing only. Historical tool content still comes exclusively from
//! the bounded process previews. Never forward raw rounds or model text.
use peer_contract::events::Activity;
use peer_contract::wire::{Interaction, SpanWire};
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Span {
    pub engine_events: bool,
    pub start: Option<u64>,
    pub offset: Option<u64>,
    pub end: Option<u64>,
    pub duration: Option<u64>,
    pub running: bool,
    pub failed: bool,
}

fn stamp_str(s: Option<&str>) -> Option<u64> {
    crate::local_time::instant(s?).and_then(|t| t.timestamp_millis().try_into().ok())
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct TimingStep {
    pub r#type: Option<String>,
    pub timing_source: Option<String>,
    #[serde(
        default,
        deserialize_with = "peer_contract::lenient::opt_lenient_string"
    )]
    pub id: Option<String>,
    pub tool_call_id: Option<String>,
    pub started_at_ms: Option<u64>,
    pub started_at: Option<String>,
    pub ended_at_ms: Option<u64>,
    pub finished_at_ms: Option<u64>,
    pub finished_at: Option<String>,
    pub ended_at: Option<String>,
    pub offset_ms: Option<u64>,
    pub duration_ms: Option<u64>,
    pub in_progress: Option<bool>,
    pub failed: Option<bool>,
    pub status: Option<String>,
    pub model_spans: Vec<TimingStep>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct TimingRound {
    pub tool_calls: Vec<TimingStep>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct TimingSummary {
    pub total_duration_ms: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct TimingMeta {
    pub diagnostic_timing: Option<TimingStep>,
    pub trace_summary: Option<TimingSummary>,
    pub model_rounds: Vec<TimingStep>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct TimingInput {
    pub worker_timing: Option<peer_contract::reply_trace::WorkerTiming>,
    pub meta: Option<TimingMeta>,
    pub started_at_ms: Option<u64>,
    pub started_at: Option<String>,
    pub ended_at_ms: Option<u64>,
    pub finished_at_ms: Option<u64>,
    pub finished_at: Option<String>,
    pub ended_at: Option<String>,
    pub duration_ms: Option<u64>,
    pub elapsed_ms: Option<u64>,
    pub in_progress: Option<bool>,
    pub failed: Option<bool>,
    pub status: Option<String>,
    pub trace_model_spans: Vec<TimingStep>,
    pub model_spans: Vec<TimingStep>,
    pub model_rounds: Vec<TimingStep>,
    pub segments: Vec<TimingStep>,
    pub direct_steps: Vec<TimingStep>,
    pub rounds: Vec<TimingRound>,
}

#[derive(Default)]
struct RawSpan<'a> {
    started_at_ms: Option<u64>,
    started_at: Option<&'a str>,
    ended_at_ms: Option<u64>,
    finished_at_ms: Option<u64>,
    finished_at: Option<&'a str>,
    ended_at: Option<&'a str>,
    offset_ms: Option<u64>,
    duration_ms: Option<u64>,
    in_progress: Option<bool>,
    failed: Option<bool>,
    status: Option<&'a str>,
}

impl Span {
    fn from_raw(r: RawSpan<'_>) -> Self {
        let start = r.started_at_ms.or_else(|| stamp_str(r.started_at));
        let end = r
            .ended_at_ms
            .or(r.finished_at_ms)
            .or_else(|| stamp_str(r.finished_at))
            .or_else(|| stamp_str(r.ended_at));
        Self {
            engine_events: false,
            start,
            end,
            offset: r.offset_ms,
            duration: end
                .zip(start)
                .and_then(|(e, s)| e.checked_sub(s))
                .or(r.duration_ms),
            running: r.in_progress == Some(true) || r.status == Some("running"),
            failed: r.failed == Some(true) || r.status == Some("failed"),
        }
    }

    fn from_wire(w: &SpanWire) -> Self {
        Self::from_raw(RawSpan {
            started_at_ms: w.started_at_ms,
            started_at: w.started_at.as_deref(),
            ended_at_ms: w.ended_at_ms,
            finished_at_ms: w.finished_at_ms,
            finished_at: w.finished_at.as_deref(),
            ended_at: w.ended_at.as_deref(),
            offset_ms: w.offset_ms,
            duration_ms: w.duration_ms,
            in_progress: w.in_progress,
            failed: w.failed,
            status: w.status.as_deref(),
        })
        .with_source(w.timing_source.as_deref())
    }

    fn from_step(s: &TimingStep) -> Self {
        Self::from_raw(RawSpan {
            started_at_ms: s.started_at_ms,
            started_at: s.started_at.as_deref(),
            ended_at_ms: s.ended_at_ms,
            finished_at_ms: s.finished_at_ms,
            finished_at: s.finished_at.as_deref(),
            ended_at: s.ended_at.as_deref(),
            offset_ms: s.offset_ms,
            duration_ms: s.duration_ms,
            in_progress: s.in_progress,
            failed: s.failed,
            status: s.status.as_deref(),
        })
        .with_source(s.timing_source.as_deref())
    }

    fn with_source(mut self, source: Option<&str>) -> Self {
        self.engine_events = source == Some("engine_events");
        self
    }

    fn model(s: &peer_contract::reply_trace::ReplyTraceModelSpan) -> Self {
        let running = s.in_progress && s.ended_at_ms.is_none();
        Self {
            engine_events: matches!(
                s.timing_source,
                Some(peer_contract::reply_trace::ReplyTraceTimingSource::EngineEvents)
            ),
            start: u64::try_from(s.started_at_ms).ok(),
            offset: None,
            end: s.ended_at_ms.and_then(|n| u64::try_from(n).ok()),
            duration: (!running).then_some(s.duration_ms),
            running,
            failed: s.failed,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TraceTiming {
    pub settled: bool,
    pub origin: Option<u64>,
    pub total: Option<u64>,
    pub tools: BTreeMap<String, Span>,
    pub model: Vec<Span>,
}

impl TraceTiming {
    // A live status can arrive without a run origin. Keep the measured
    // duration in that case, just as we do for an already settled turn.
    pub(crate) fn live_origin(&self, running: bool) -> Option<u64> {
        self.origin
            .filter(|&start| running && !self.settled && start > 0)
    }

    pub(crate) fn read_input(input: &TimingInput) -> Self {
        let diag = input
            .meta
            .as_ref()
            .and_then(|m| m.diagnostic_timing.as_ref());
        let diag_span = diag.map(Span::from_step);
        let turn = Span::from_raw(RawSpan {
            started_at_ms: input.started_at_ms,
            started_at: input.started_at.as_deref(),
            ended_at_ms: input.ended_at_ms,
            finished_at_ms: input.finished_at_ms,
            finished_at: input.finished_at.as_deref(),
            ended_at: input.ended_at.as_deref(),
            duration_ms: input.duration_ms,
            in_progress: input.in_progress,
            failed: input.failed,
            status: input.status.as_deref(),
            ..Default::default()
        });
        let mut timing = Self {
            origin: turn.start.or_else(|| diag_span.and_then(|s| s.start)),
            total: input
                .meta
                .as_ref()
                .and_then(|m| m.trace_summary.as_ref())
                .and_then(|t| t.total_duration_ms)
                .or(turn.duration)
                .or_else(|| diag_span.and_then(|s| s.duration))
                .or(input.elapsed_ms),
            ..Self::default()
        };
        let empty = [];
        let meta_rounds = input
            .meta
            .as_ref()
            .map_or(&empty[..], |m| m.model_rounds.as_slice());
        for source in [
            input.trace_model_spans.as_slice(),
            input.model_spans.as_slice(),
            diag.map_or(&empty[..], |d| d.model_spans.as_slice()),
            input.model_rounds.as_slice(),
            meta_rounds,
        ] {
            timing.model = source
                .iter()
                .map(Span::from_step)
                .filter(|s| s.start.is_some() || s.duration.is_some() || s.offset.is_some())
                .collect();
            if !timing.model.is_empty() {
                break;
            }
        }
        if let Some(clock) = &input.worker_timing
            && let Ok(start) = u64::try_from(clock.started_at_ms)
        {
            timing.origin = Some(start);
            timing.settled = clock.ended_at_ms.is_some();
            timing.total = clock
                .ended_at_ms
                .and_then(|t| u64::try_from(t).ok())
                .and_then(|t| t.checked_sub(start));
            timing.model = clock.model_spans.iter().map(Span::model).collect();
        }
        let calls = input.rounds.iter().flat_map(|r| r.tool_calls.iter());
        for (i, step) in input
            .segments
            .iter()
            .chain(&input.direct_steps)
            .chain(calls)
            .enumerate()
        {
            if matches!(step.r#type.as_deref(), Some("thinking" | "text")) {
                continue;
            }
            let span = Span::from_step(step);
            if span.start.is_none() && span.duration.is_none() && span.offset.is_none() {
                continue;
            }
            let id = step
                .tool_call_id
                .clone()
                .or_else(|| step.id.clone())
                .unwrap_or_else(|| format!("step-{i}"));
            timing.tools.insert(id, span);
        }
        timing
    }

    pub(crate) fn read_interaction(row: &Interaction) -> Self {
        let diag = row.meta.as_ref().and_then(|m| m.diagnostic_timing.as_ref());
        let turn = Span::from_raw(RawSpan {
            started_at: row.created_at.as_deref().or(row.at.as_deref()),
            duration_ms: row.duration_ms,
            status: row.state.as_deref(),
            ..Default::default()
        });
        let diag_span = diag.map(|d| {
            Span::from_raw(RawSpan {
                started_at: d.started_at.as_deref(),
                duration_ms: d.duration_ms,
                ..Default::default()
            })
        });
        let mut timing = Self {
            origin: turn.start.or_else(|| diag_span.and_then(|s| s.start)),
            total: row
                .meta
                .as_ref()
                .and_then(|m| m.trace_summary.as_ref())
                .and_then(|t| t.total_duration_ms)
                .or(turn.duration)
                .or_else(|| diag_span.and_then(|s| s.duration))
                .or(row.elapsed_ms),
            ..Self::default()
        };
        let diag_spans = diag.and_then(|d| d.model_spans.as_deref());
        let meta_rounds = row.meta.as_ref().and_then(|m| m.model_rounds.as_deref());
        for source in [
            row.trace_model_spans.as_deref(),
            row.model_spans.as_deref(),
            diag_spans,
            meta_rounds,
        ]
        .into_iter()
        .flatten()
        {
            timing.model = source
                .iter()
                .map(Span::from_wire)
                .filter(|s| s.start.is_some() || s.duration.is_some() || s.offset.is_some())
                .collect();
            if !timing.model.is_empty() {
                break;
            }
        }
        for (i, step) in row
            .direct_steps
            .as_deref()
            .unwrap_or_default()
            .iter()
            .enumerate()
        {
            let span = Span::from_raw(RawSpan {
                started_at_ms: step.started_at_ms,
                started_at: step.started_at.as_deref(),
                ended_at_ms: step.ended_at_ms,
                finished_at_ms: step.finished_at_ms,
                finished_at: step.finished_at.as_deref(),
                ended_at: step.ended_at.as_deref(),
                offset_ms: step.offset_ms,
                duration_ms: step.duration_ms,
                in_progress: step.in_progress,
                failed: step.failed,
                status: step.status.as_deref(),
            });
            if span.start.is_none() && span.duration.is_none() && span.offset.is_none() {
                continue;
            }
            let id = step
                .tool_call_id
                .clone()
                .unwrap_or_else(|| format!("step-{i}"));
            timing.tools.insert(id, span);
        }
        timing
    }

    pub(crate) fn read_activity(act: &Activity) -> Self {
        let start = act
            .started_at_ms
            .and_then(|n| u64::try_from(n).ok())
            .or_else(|| stamp_str(act.started_at.as_deref()));
        let end = stamp_str(act.finished_at.as_deref());
        let mut timing = Self {
            origin: start,
            total: end
                .zip(start)
                .and_then(|(e, s)| e.checked_sub(s))
                .or_else(|| act.elapsed_ms.and_then(|n| u64::try_from(n).ok())),
            ..Self::default()
        };
        let model_src = act
            .trace_model_spans
            .as_deref()
            .filter(|s| !s.is_empty())
            .or(act.model_spans.as_deref())
            .unwrap_or_default();
        timing.model = model_src.iter().map(Span::model).collect();
        for (i, seg) in act
            .segments
            .as_deref()
            .unwrap_or_default()
            .iter()
            .enumerate()
        {
            let s = Span::from_raw(RawSpan {
                started_at_ms: seg.started_at_ms.and_then(|n| u64::try_from(n).ok()),
                started_at: seg.started_at.as_deref(),
                ended_at_ms: seg.ended_at_ms.and_then(|n| u64::try_from(n).ok()),
                finished_at: seg.finished_at.as_deref(),
                duration_ms: seg.duration_ms,
                status: seg.status.as_deref(),
                ..Default::default()
            });
            if s.start.is_none() && s.duration.is_none() {
                continue;
            }
            let id = seg
                .tool_call_id
                .clone()
                .or_else(|| seg.id.clone())
                .unwrap_or_else(|| format!("step-{i}"));
            timing.tools.insert(id, s);
        }
        timing
    }

    pub(crate) fn update(&mut self, new: &Self) {
        self.settled |= new.settled;
        self.origin = new.origin.or(self.origin);
        self.total = new.total.or(self.total);
        if !new.model.is_empty() {
            self.model.clone_from(&new.model);
        }
        self.tools.extend(new.tools.clone());
    }
}

//! Reply timing from received external engine events, scoped to one dispatch.
use peer_protocol::reply_trace::{ReplyTraceModelSpan, ReplyTraceTimingSource};
use std::{collections::HashSet, time::Instant};

const MAX_SPANS: usize = 100;
const MIN_SILENT_SPAN_MS: u64 = 50;

struct Clock {
    started_at_ms: i64,
    monotonic: Instant,
}

struct OpenSpan {
    id: u32,
    started_at_ms: i64,
    output: Option<OutputVisibility>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum OutputVisibility {
    Private,
    Public,
}

impl OpenSpan {
    fn project(&self, end: Option<i64>) -> ReplyTraceModelSpan {
        ReplyTraceModelSpan {
            id: Some(self.id),
            timing_source: Some(ReplyTraceTimingSource::EngineEvents),
            started_at_ms: self.started_at_ms,
            ended_at_ms: end,
            in_progress: end.is_none(),
            duration_ms: end.map_or(0, |end| end.saturating_sub(self.started_at_ms) as u64),
            failed: false,
            text: None,
        }
    }
}

#[derive(Default)]
pub(crate) struct ExternalModelTrace {
    clock: Option<Clock>,
    finished_at_ms: Option<i64>,
    tools: HashSet<String>,
    approvals: usize,
    next_id: u32,
    open: Option<OpenSpan>,
    closed: Vec<ReplyTraceModelSpan>,
}

impl ExternalModelTrace {
    pub(crate) fn dispatch(&mut self) -> i64 {
        let monotonic = Instant::now();
        let started_at_ms = system_time_ms();
        self.begin(Clock {
            started_at_ms,
            monotonic,
        });
        started_at_ms
    }

    fn begin(&mut self, clock: Clock) {
        let started = clock.started_at_ms;
        self.clock = Some(clock);
        self.reopen(started);
    }

    pub(crate) fn dispatched_at(&self) -> Option<i64> {
        self.clock.as_ref().map(|c| c.started_at_ms)
    }

    pub(crate) fn now_ms(&self) -> i64 {
        self.clock.as_ref().map_or_else(system_time_ms, |clock| {
            clock.started_at_ms.saturating_add(
                i64::try_from(clock.monotonic.elapsed().as_millis()).unwrap_or(i64::MAX),
            )
        })
    }

    pub(crate) fn bounds(&self) -> Option<(i64, i64)> {
        Some((self.clock.as_ref()?.started_at_ms, self.finished_at_ms?))
    }

    pub(crate) fn tool_started(&mut self, id: &str, at: i64) {
        if self.tools.insert(id.to_owned()) {
            self.close(at);
        }
    }

    pub(crate) fn tool_finished(&mut self, id: &str, at: i64) {
        if self.tools.remove(id) {
            self.reopen(at);
        }
    }

    pub(crate) fn approval_started(&mut self, at: i64) {
        self.approvals += 1;
        self.close(at);
    }

    pub(crate) fn approval_finished(&mut self, at: i64) {
        if self.approvals > 0 {
            self.approvals -= 1;
            self.reopen(at);
        }
    }

    pub(crate) fn observe_output(&mut self, visibility: OutputVisibility, delta: &str) {
        if let Some(open) = &mut self.open
            && !delta.trim().is_empty()
        {
            open.output = open.output.max(Some(visibility));
        }
    }

    /// Freeze before process cleanup so the settled turn uses the last live clock.
    pub(crate) fn settle(&mut self, at: i64) {
        self.close(at);
        self.finished_at_ms.get_or_insert(at);
    }

    pub(crate) fn live_spans(&self) -> Vec<ReplyTraceModelSpan> {
        let mut spans = self.closed.clone();
        spans.extend(self.open.iter().map(|open| open.project(None)));
        spans
    }

    pub(crate) fn settled_spans(&self) -> &[ReplyTraceModelSpan] {
        &self.closed
    }

    fn close(&mut self, at: i64) {
        if let Some(open) = self.open.take() {
            let span = open.project(Some(at.max(open.started_at_ms)));
            if span.duration_ms >= MIN_SILENT_SPAN_MS
                || open.output == Some(OutputVisibility::Public)
            {
                self.closed.push(span);
            }
        }
    }

    fn reopen(&mut self, at: i64) {
        if self.clock.is_some()
            && self.finished_at_ms.is_none()
            && self.tools.is_empty()
            && self.approvals == 0
            && self.open.is_none()
            && self.closed.len() < MAX_SPANS
        {
            self.open = Some(OpenSpan {
                id: self.next_id,
                started_at_ms: at,
                output: None,
            });
            self.next_id += 1;
        }
    }
}

fn system_time_ms() -> i64 {
    (time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64
}

pub(crate) fn wall_time_iso(ms: i64) -> String {
    time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000)
        .ok()
        .and_then(crate::format_iso)
        .unwrap_or_else(crate::now_iso)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started_trace() -> ExternalModelTrace {
        let mut trace = ExternalModelTrace::default();
        trace.begin(Clock {
            started_at_ms: 1_000,
            monotonic: Instant::now(),
        });
        trace
    }

    #[test]
    fn overlapping_tools_and_approval_close_one_open_span() {
        let mut trace = started_trace();
        let first = trace.live_spans().pop().unwrap();
        assert!(first.in_progress);
        assert_eq!(first.ended_at_ms, None);
        trace.tool_started("first", 1_600);
        trace.tool_started("second", 1_700);
        trace.approval_started(1_800);
        trace.approval_started(1_850);
        trace.tool_finished("second", 1_900);
        trace.tool_finished("first", 1_950);
        trace.approval_finished(2_000);
        assert_eq!(trace.live_spans().len(), 1);
        trace.approval_finished(32_000);
        let live = trace.live_spans();
        assert_eq!(live[0].id, first.id);
        assert_eq!(live[0].ended_at_ms, Some(1_600));
        assert_eq!(live[1].started_at_ms, 32_000);
        assert!(live[1].in_progress);

        trace.settle(32_750);
        assert_eq!(trace.bounds(), Some((1_000, 32_750)));
        let final_spans = trace.settled_spans();
        assert_eq!(final_spans, trace.live_spans());
        assert_eq!(final_spans[0], live[0]);
        assert_eq!(final_spans[1].id, live[1].id);
        assert_eq!(final_spans[1].started_at_ms, live[1].started_at_ms);
        assert_eq!(final_spans[1].duration_ms, 750);
        assert!(!final_spans[1].in_progress);
    }

    #[test]
    fn discards_brief_silence_and_private_only_output() {
        let mut trace = started_trace();
        trace.tool_started("first", 1_100);
        trace.tool_finished("first", 1_500);
        trace.observe_output(OutputVisibility::Private, "sensitive thought");
        trace.tool_started("second", 1_501);
        trace.tool_finished("second", 1_900);
        trace.observe_output(OutputVisibility::Public, "visible");
        trace.observe_output(OutputVisibility::Private, "more private text");
        trace.tool_started("third", 1_901);
        trace.tool_finished("third", 2_000);
        trace.settle(2_001);
        let shapes: Vec<_> = trace
            .settled_spans()
            .iter()
            .map(|span| (span.id, span.started_at_ms, span.duration_ms, &span.text))
            .collect();
        assert_eq!(
            shapes,
            [(Some(0), 1_000, 100, &None), (Some(2), 1_900, 1, &None)]
        );
    }

    #[test]
    fn interrupted_turn_during_approval_does_not_reopen() {
        let mut trace = started_trace();
        trace.approval_started(1_400);
        trace.settle(40_000);
        trace.approval_finished(40_010);
        trace.settle(40_020);
        assert_eq!(trace.bounds(), Some((1_000, 40_000)));
        assert_eq!(trace.live_spans().len(), 1);
        assert_eq!(trace.live_spans()[0].ended_at_ms, Some(1_400));
    }
}

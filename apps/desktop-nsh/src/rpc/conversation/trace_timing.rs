//! Numeric timing only. Historical tool content still comes exclusively from
//! the bounded process previews. Never forward raw rounds or model text.
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Span {
    pub start: Option<u64>,
    pub offset: Option<u64>,
    pub end: Option<u64>,
    pub duration: Option<u64>,
    pub running: bool,
    pub failed: bool,
}

fn stamp(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| {
        crate::local_time::instant(v.as_str()?)?
            .timestamp_millis()
            .try_into()
            .ok()
    })
}
impl Span {
    fn read(v: &Value) -> Self {
        let start = stamp(&v["startedAtMs"]).or_else(|| stamp(&v["startedAt"]));
        let end = ["endedAtMs", "finishedAtMs", "finishedAt", "endedAt"]
            .iter()
            .find_map(|k| stamp(&v[*k]));
        Self {
            start,
            end,
            offset: v["offsetMs"].as_u64(),
            duration: end
                .zip(start)
                .and_then(|(e, s)| e.checked_sub(s))
                .or_else(|| v["durationMs"].as_u64()),
            running: v["inProgress"] == true || v["status"] == "running",
            failed: v["failed"] == true || v["status"] == "failed",
        }
    }
}
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TraceTiming {
    pub origin: Option<u64>,
    pub total: Option<u64>,
    pub tools: BTreeMap<String, Span>,
    pub model: Vec<Span>,
}
impl TraceTiming {
    pub(crate) fn read(row: &Value) -> Self {
        let diag = &row["meta"]["diagnosticTiming"];
        let turn = Span::read(row);
        let diagnostic = Span::read(diag);
        let mut timing = Self {
            origin: turn.start.or(diagnostic.start),
            total: row["meta"]["traceSummary"]["totalDurationMs"]
                .as_u64()
                .or(turn.duration)
                .or(diagnostic.duration)
                .or(row["elapsedMs"].as_u64()),
            ..Self::default()
        };
        for source in [
            &row["traceModelSpans"],
            &row["modelSpans"],
            &diag["modelSpans"],
            &row["modelRounds"],
            &row["meta"]["modelRounds"],
        ] {
            timing.model = source
                .as_array()
                .into_iter()
                .flatten()
                .map(Span::read)
                .filter(|s| s.start.is_some() || s.duration.is_some() || s.offset.is_some())
                .collect();
            if !timing.model.is_empty() {
                break;
            }
        }
        let calls = row["rounds"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|r| r["toolCalls"].as_array().into_iter().flatten());
        for (i, step) in row["segments"]
            .as_array()
            .into_iter()
            .flatten()
            .chain(row["directSteps"].as_array().into_iter().flatten())
            .chain(calls)
            .enumerate()
        {
            let span = Span::read(step);
            if span.start.is_none() && span.duration.is_none() && span.offset.is_none() {
                continue;
            }
            let id = step["toolCallId"]
                .as_str()
                .or_else(|| step["id"].as_str())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("step-{i}"));
            timing.tools.insert(id, span);
        }
        timing
    }
    pub(crate) fn update(&mut self, new: &Self) {
        self.origin = new.origin.or(self.origin);
        self.total = new.total.or(self.total);
        if !new.model.is_empty() {
            self.model.clone_from(&new.model)
        }
        self.tools.extend(new.tools.clone());
    }
}

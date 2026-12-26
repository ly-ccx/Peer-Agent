//! List pages and their counts share one read view, including worker snapshots.
use super::*;

type Slice = (MatterGroup, Option<(String, u64)>, u32);
type Item = (Value, MatterListBatchEntry, Option<Value>);
type Page = (Vec<Item>, bool);
type Window = ((u64, u64), Vec<Page>);

impl MatterRead<'_> {
    pub(super) fn checkpoint_for(&self, run: &Value) -> MatterStoreResult<Option<Value>> {
        match (run["planId"].as_str(), run["runId"].as_str()) {
            (Some(plan), Some(id)) => self.worker_snapshot(plan, id),
            _ => Ok(None),
        }
    }
    fn list_item(&self, doc: Value, signals: MatterListBatchEntry) -> MatterStoreResult<Item> {
        let snapshot = match signals.latest_run.as_ref() {
            Some(run)
                if signals.latest_host_status.as_deref() == Some("result_ready")
                    || run["state"] == "blocked"
                    || run["hostStatus"] == "blocked" =>
            {
                self.checkpoint_for(run)?
            }
            _ => None,
        };
        Ok((doc, signals, snapshot))
    }
}
impl MatterQuery<Window> {
    pub fn list_window(groups: Vec<Slice>) -> Self {
        Self::new(move |r| {
            let counts = r.counts()?;
            let mut pages = Vec::with_capacity(groups.len());
            for (group, before, limit) in groups {
                let mut rows = r.list(
                    group,
                    before.as_ref().map(|(at, n)| (at.as_str(), *n)),
                    limit.checked_add(1).ok_or(E::Invalid)?,
                )?;
                let more = rows.len() > limit as usize;
                rows.truncate(limit as usize);
                let ids = rows
                    .iter()
                    .map(|doc| {
                        doc["matterId"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .ok_or(E::Invalid)
                    })
                    .collect::<MatterStoreResult<Vec<_>>>()?;
                let mut signals = r.list_batch_signals(&ids)?;
                let mut items = Vec::with_capacity(rows.len());
                for doc in rows {
                    let entry = signals
                        .remove(doc["matterId"].as_str().ok_or(E::Invalid)?)
                        .ok_or(E::Unavailable)?;
                    items.push(r.list_item(doc, entry)?);
                }
                pages.push((items, more));
            }
            Ok((counts, pages))
        })
    }
}
impl MatterQuery<Item> {
    pub fn summary_item(id: &str) -> Self {
        let id = id.to_owned();
        Self::new(move |r| {
            let doc = r.get(&id)?;
            let (run_count, latest_host_status) = r.run_summary_signal(&id)?;
            let entry = MatterListBatchEntry {
                run_count,
                latest_host_status,
                latest_run: r.runs(&id, 0, 1, false)?.pop(),
                open_collaboration_events: r.open_collaboration_events(&id)?,
                latest_event_seq: r.latest_matter_event_seq(&id)?,
                latest_artifacts: r.latest_matter_artifacts(&id)?,
                open_gate: r.open_gate(&id)?,
                presentation_records: r.presentation_records(&id)?,
            };
            r.list_item(doc, entry)
        })
    }
}
type Context = (Value, u64, Vec<(Value, Option<Value>)>, Vec<Activity>);
impl MatterQuery<Context> {
    pub fn turn_context(id: &str) -> Self {
        let id = id.to_owned();
        Self::new(move |r| {
            let doc = r.get(&id)?;
            let seq = r.activities(&id, 0, 1)?.first().map_or(0, |a| a.seq);
            let runs = r
                .runs(&id, 0, 8, false)?
                .into_iter()
                .map(|run| {
                    let checkpoint = r.checkpoint_for(&run)?;
                    Ok((run, checkpoint))
                })
                .collect::<MatterStoreResult<_>>()?;
            Ok((doc, seq, runs, r.recent_activities(&id, 6)?))
        })
    }
}

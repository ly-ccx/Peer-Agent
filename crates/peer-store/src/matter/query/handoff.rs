//! Read-side inputs for handoff and its existing transactional recheck.
use super::*;

type Handoff = (
    bool,
    Option<Value>,
    Vec<Value>,
    bool,
    Option<bool>,
    Vec<Activity>,
);
impl MatterQuery<(Value, Handoff)> {
    pub fn handoff(id: &str) -> Self {
        let id = id.to_owned();
        Self::new(move |r| {
            Ok((
                r.get(&id)?,
                (
                    r.has_unreconciled_fence(&id)?,
                    r.runs(&id, 0, 1, false)?.pop(),
                    r.runs(&id, 0, 101, true)?,
                    r.has_unsettled_execution(&id)?,
                    r.blocking_task_command(&id)?,
                    r.recent_activities(&id, 32)?,
                ),
            ))
        })
    }
}
type RetryInputs = (u64, Option<Value>, Vec<MatterArtifactRecord>);
type Retry = (Option<String>, RetryInputs, Option<Vec<Value>>);
impl MatterQuery<Option<Retry>> {
    pub fn retry_inputs(id: &str) -> Self {
        let id = id.to_owned();
        Self::new(move |r| {
            let doc = r.get(&id)?;
            if doc["pendingHandoff"].is_object() {
                return Ok(None);
            }
            let run = doc["activeRunId"].as_str().map(str::to_owned);
            let inputs = r.retry_baseline_inputs(&id, run.as_deref())?;
            let trail = r.retry_trail(&id, inputs.0)?;
            Ok(Some((run, inputs, trail)))
        })
    }
}
impl MatterRead<'_> {
    pub fn retry_baseline_inputs(
        &self,
        id: &str,
        run: Option<&str>,
    ) -> MatterStoreResult<RetryInputs> {
        let seq = self.last_activity_seq(id)?;
        match run {
            None => Ok((seq, None, vec![])),
            Some(run) => Ok((
                seq,
                self.run_by_identity(id, run, None)?,
                self.latest_matter_artifacts(id)?,
            )),
        }
    }
    /// Stop at the existing owner boundary. None preserves malformed-payload
    /// rejection separately from SQLite failures and an empty retry trail.
    pub fn retry_trail(&self, id: &str, mut after: u64) -> MatterStoreResult<Option<Vec<Value>>> {
        let mut trail = vec![];
        let mut end = self.latest_matter_event_seq(id)?;
        while end > 0 {
            let start = (end - 64).max(0);
            for row in self
                .list_matter_events(id, start, (end - start) as u32)?
                .into_iter()
                .rev()
            {
                if row.author_role == "owner"
                    && (match serde_json::from_str::<Value>(&row.payload_json) {
                        Ok(v) => v,
                        Err(_) => return Ok(None),
                    })["staleRunReply"]
                        != true
                {
                    return Ok(Some(trail));
                }
                if row.kind != "handoff_run"
                    && !(row.kind == "revision_request" && row.author_role == "parent_bot")
                {
                    continue;
                }
                let payload: Value = match serde_json::from_str(&row.payload_json) {
                    Ok(v) => v,
                    Err(_) => return Ok(None),
                };
                if payload["staleRunReply"] == true {
                    continue;
                }
                let before = &payload["retryBaseline"];
                // Legacy owner upgrades were recorded as host handoffs.
                if row.kind == "handoff_run"
                    && before.is_null()
                    && payload["parentContractDigest"].is_null()
                    && payload["executionContract"]["grant_origin"]
                        .as_str()
                        .is_some_and(|v| v.starts_with("upgrade:"))
                {
                    return Ok(Some(trail));
                }
                // UI reruns can exist only in the activity log.
                if let Some(mut seq) = before["activitySeq"].as_u64() {
                    while seq < after {
                        let page = self.activities(id, seq, 100)?;
                        let Some(last) = page.last() else { break };
                        if page.iter().any(|a| a.actor_kind == "user") {
                            return Ok(Some(trail));
                        }
                        if last.seq <= seq {
                            return Err(E::Invalid);
                        }
                        seq = last.seq;
                    }
                }
                after = before["activitySeq"].as_u64().unwrap_or_default();
                trail.push(before.clone());
            }
            end = start;
        }
        Ok(Some(trail))
    }
}

//! A closed review proof. Every lookup is restricted to a dependency captured
//! under the original caller. No connection escapes into file or tool checks.
use super::*;
use peer_protocol::project_matter::{MatterNonRunCandidate, MatterReviewCandidate};
use std::collections::HashMap;

type Steps = Vec<(String, i64, String, Value)>;
#[derive(Default)]
pub struct ReviewSnapshot {
    id: Option<String>,
    doc: Value,
    runs: Vec<Value>,
    exact: HashMap<(String, u64), Option<Value>>,
    checkpoints: HashMap<(String, String), Option<Value>>,
    result: Option<(String, bool)>,
    receipts: HashMap<String, Option<Value>>,
    steps: HashMap<Vec<String>, Steps>,
    direct: Option<bool>,
    settlement: Option<(bool, bool, Vec<Value>)>,
}
type Review = (Value, ReviewSnapshot);

impl ReviewSnapshot {
    fn check(&self, id: &str) -> MatterStoreResult<()> {
        if self.id.as_deref() != Some(id) {
            return Err(E::Unavailable);
        }
        Ok(())
    }
    pub fn get(&self, id: &str) -> MatterStoreResult<Value> {
        self.check(id)?;
        Ok(self.doc.clone())
    }
    pub fn run(&self, id: &str, session: &str, epoch: u64) -> MatterStoreResult<Value> {
        self.check(id)?;
        self.exact
            .get(&(session.to_owned(), epoch))
            .ok_or(E::Unavailable)?
            .clone()
            .ok_or(E::NotFound)
    }
    pub fn runs(
        &self,
        id: &str,
        offset: u32,
        limit: u32,
        live: bool,
    ) -> MatterStoreResult<Vec<Value>> {
        self.check(id)?;
        let source = if live {
            &self.settlement.as_ref().ok_or(E::Unavailable)?.2
        } else if offset == 0 && limit <= 100 {
            &self.runs
        } else {
            return Err(E::Unavailable);
        };
        Ok(source
            .iter()
            .skip(offset as usize)
            .take(limit as usize)
            .cloned()
            .collect())
    }
    pub fn current_result(&self, id: &str, revision: &str) -> MatterStoreResult<bool> {
        self.check(id)?;
        self.result
            .as_ref()
            .filter(|(r, _)| revision == r)
            .map(|(_, ok)| *ok)
            .ok_or(E::Unavailable)
    }
    pub fn worker_snapshot(&self, plan: &str, run: &str) -> MatterStoreResult<Option<Value>> {
        self.checkpoints
            .get(&(plan.to_owned(), run.to_owned()))
            .cloned()
            .ok_or(E::Unavailable)
    }
    pub fn decision_receipt(&self, id: &str, key: &str) -> MatterStoreResult<Option<Value>> {
        self.check(id)?;
        self.receipts.get(key).cloned().ok_or(E::Unavailable)
    }
    pub fn require_never_dispatched(&self, id: &str) -> MatterStoreResult<()> {
        self.check(id)?;
        if self.direct.ok_or(E::Unavailable)? {
            Ok(())
        } else {
            Err(E::OperationConflict)
        }
    }
    pub fn foreground_tool_steps(
        &self,
        id: Option<&str>,
        refs: &[String],
    ) -> MatterStoreResult<Steps> {
        if self.id.as_deref() != id {
            return Err(E::Unavailable);
        }
        self.steps.get(refs).cloned().ok_or(E::Unavailable)
    }
    pub fn has_unsettled_execution(&self, id: &str) -> MatterStoreResult<bool> {
        self.check(id)?;
        Ok(self.settlement.as_ref().ok_or(E::Unavailable)?.0)
    }
    pub fn has_dispatch_intent(&self, id: &str) -> MatterStoreResult<bool> {
        self.check(id)?;
        Ok(self.settlement.as_ref().ok_or(E::Unavailable)?.1)
    }
    fn capture_steps(&mut self, r: &MatterRead<'_>, refs: Vec<String>) -> MatterStoreResult<()> {
        if !refs.is_empty() && refs.len() <= 100 && !self.steps.contains_key(&refs) {
            let rows = r.foreground_tool_steps(self.id.as_deref(), &refs)?;
            self.steps.insert(refs, rows);
        }
        Ok(())
    }
    fn capture_run(
        &mut self,
        r: &MatterRead<'_>,
        id: &str,
        session: &str,
        epoch: u64,
    ) -> MatterStoreResult<()> {
        let row = match r.run(id, session, epoch) {
            Ok(row) => Some(row),
            Err(E::NotFound) => None,
            Err(e) => return Err(e),
        };
        if let Some(run) = &row {
            self.capture_checkpoint(r, run)?;
        }
        self.exact.insert((session.to_owned(), epoch), row);
        Ok(())
    }
    pub(super) fn capture_checkpoint(
        &mut self,
        r: &MatterRead<'_>,
        run: &Value,
    ) -> MatterStoreResult<()> {
        if let (Some(plan), Some(worker)) = (run["planId"].as_str(), run["runId"].as_str()) {
            self.checkpoints.insert(
                (plan.to_owned(), worker.to_owned()),
                r.worker_snapshot(plan, worker)?,
            );
        }
        Ok(())
    }
    fn dispatch(&mut self, r: &MatterRead<'_>, id: &str) -> MatterStoreResult<()> {
        self.direct = Some(match r.require_never_dispatched(id) {
            Ok(()) => true,
            Err(E::OperationConflict) => false,
            Err(e) => return Err(e),
        });
        Ok(())
    }
    pub(super) fn from_doc(r: &MatterRead<'_>, doc: &Value) -> MatterStoreResult<Self> {
        let id = doc["matterId"].as_str().ok_or(E::Invalid)?;
        let mut proof = Self {
            id: Some(id.to_owned()),
            doc: doc.clone(),
            ..Self::default()
        };
        let review = &doc["review"];
        if review["reviewId"].is_null()
            || matches!(doc["status"].as_str(), Some("delivered" | "cancelled"))
            || doc["cancelSettling"] == true
        {
            return Ok(proof);
        }
        for check in review["criteria"].as_array().into_iter().flatten() {
            if let Some(key) = check["waiverReceiptRef"].as_str() {
                proof
                    .receipts
                    .insert(key.to_owned(), r.decision_receipt(id, key)?);
            }
        }
        match serde_json::from_value::<MatterReviewCandidate>(review["candidate"].clone()) {
            Ok(MatterReviewCandidate::Run(version)) => {
                proof.capture_run(r, id, &version.session_id, version.follow_up_epoch)?;
                let revision = version.result_revision;
                proof.result = Some((revision.clone(), r.current_result(id, &revision)?));
                let runs = r.runs(id, 0, 100, false)?;
                for run in &runs {
                    if run["executionMode"] == "read_only_review"
                        && run["state"] == "settled"
                        && run["briefRevision"] == doc["briefRevision"]
                    {
                        proof.capture_checkpoint(r, run)?;
                    }
                }
                proof.runs = runs;
            }
            Ok(MatterReviewCandidate::Other(MatterNonRunCandidate::Direct { evidence_refs })) => {
                proof.runs = r.runs(id, 0, 1, false)?;
                proof.dispatch(r, id)?;
                if proof.direct == Some(true) && doc["historyWithheld"] != true {
                    proof.capture_steps(r, evidence_refs)?;
                }
            }
            _ => {}
        }
        Ok(proof)
    }
    pub(super) fn delivery(
        &mut self,
        r: &MatterRead<'_>,
        doc: &Value,
        selected: Option<&str>,
    ) -> MatterStoreResult<()> {
        let id = doc["matterId"].as_str().ok_or(E::Invalid)?;
        self.dispatch(r, id)?;
        if selected.is_some() {
            self.runs = r.runs(id, 0, 100, false)?;
        }
        for link in doc["pullRequestLinks"].as_array().into_iter().flatten() {
            if let Some(reference) = link["sourceRef"]["evidenceRef"].as_str() {
                self.capture_steps(r, vec![reference.to_owned()])?;
            }
        }
        for delivery in std::iter::once(&doc["delivery"])
            .chain(doc["deliveryHistory"].as_array().into_iter().flatten())
        {
            if let Some(key) = selected {
                let Some(item) = delivery["deliverables"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|item| item["deliverableId"] == key)
                else {
                    continue;
                };
                let run = &item["runRef"];
                if let (Some(session), Some(epoch)) =
                    (run["sessionId"].as_str(), run["followUpEpoch"].as_u64())
                {
                    self.capture_run(r, id, session, epoch)?;
                }
                if let Some(reference) = item["sourceRef"]["evidenceRef"].as_str() {
                    self.capture_steps(r, vec![reference.to_owned()])?;
                }
            }
            if self.direct == Some(true)
                && delivery["review"]["candidateVersion"]["kind"] == "direct"
            {
                let refs: Vec<_> = delivery["evidenceRefs"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .take(100)
                    .map(str::to_owned)
                    .collect();
                self.capture_steps(r, refs)?;
            }
        }
        Ok(())
    }
}
impl MatterQuery<Review> {
    pub fn review(id: &str) -> Self {
        Self::review_inputs(id, false)
    }
    pub fn close_preview(id: &str) -> Self {
        Self::review_inputs(id, true)
    }
    fn review_inputs(id: &str, closing: bool) -> Self {
        let id = id.to_owned();
        Self::new(move |r| {
            let doc = r.get(&id)?;
            let mut proof = ReviewSnapshot::from_doc(r, &doc)?;
            if closing {
                let unsettled = r.has_unsettled_execution(&id)?;
                let mut runs = vec![];
                if unsettled {
                    for offset in (0..).step_by(100) {
                        let page = r.runs(&id, offset, 100, true)?;
                        let last = page.len() < 100;
                        runs.extend(page);
                        if last {
                            break;
                        }
                    }
                }
                proof.settlement = Some((
                    unsettled,
                    unsettled && !runs.is_empty() && r.has_dispatch_intent(&id)?,
                    runs,
                ));
            }
            Ok((doc, proof))
        })
    }
    pub fn deliverable(id: &str, selected: &str) -> Self {
        let (id, selected) = (id.to_owned(), selected.to_owned());
        Self::new(move |r| {
            let doc = r.get(&id)?;
            let mut facts = ReviewSnapshot {
                id: Some(id),
                doc: doc.clone(),
                ..ReviewSnapshot::default()
            };
            if doc["historyWithheld"] != true
                && doc["status"] != "cancelled"
                && doc["cancelSettling"] != true
            {
                facts.delivery(r, &doc, Some(&selected))?;
            }
            Ok((doc, facts))
        })
    }
}
impl MatterQuery<ReviewSnapshot> {
    pub fn foreground_evidence(id: Option<&str>, refs: &[String]) -> Self {
        let id = id.map(str::to_owned);
        let refs = refs.to_owned();
        Self::new(move |r| {
            if let Some(id) = &id {
                r.get(id)?;
            }
            let mut facts = ReviewSnapshot {
                id,
                ..ReviewSnapshot::default()
            };
            facts.capture_steps(r, refs)?;
            Ok(facts)
        })
    }
    pub fn waiver(id: &str, receipt: &str) -> Self {
        let (id, receipt) = (id.to_owned(), receipt.to_owned());
        Self::new(move |r| {
            let decision = r.decision_receipt(&id, &receipt)?;
            let mut facts = ReviewSnapshot {
                id: Some(id),
                ..ReviewSnapshot::default()
            };
            facts.receipts.insert(receipt, decision);
            Ok(facts)
        })
    }
}

impl MatterQuery<Vec<Review>> {
    pub fn dossiers(target: Option<&str>) -> Self {
        let target = target.map(str::to_owned);
        Self::new(move |r| {
            let mut records = Vec::new();
            if let Some(id) = target {
                let doc = r.get(&id)?;
                let proof = ReviewSnapshot::from_doc(r, &doc)?;
                return Ok(vec![(doc, proof)]);
            }
            use MatterGroup::*;
            for group in [NeedsYou, Active, Delivered, Cancelled] {
                let mut before: Option<(String, u64)> = None;
                loop {
                    let rows =
                        r.list(group, before.as_ref().map(|(at, n)| (at.as_str(), *n)), 100)?;
                    let more = rows.len() == 100;
                    if more {
                        let last = &rows[99];
                        let time = if group == Delivered {
                            last["delivery"]["deliveredAt"].as_str()
                        } else {
                            None
                        }
                        .or_else(|| last["lastEffectiveChangeAt"].as_str())
                        .ok_or(E::Invalid)?;
                        let next = (time.to_owned(), last["number"].as_u64().ok_or(E::Invalid)?);
                        if before.as_ref() == Some(&next) {
                            return Err(E::Invalid);
                        }
                        before = Some(next);
                    }
                    for doc in rows {
                        let proof = ReviewSnapshot::from_doc(r, &doc)?;
                        records.push((doc, proof));
                    }
                    if !more {
                        break;
                    }
                }
            }
            Ok(records)
        })
    }
}

impl MatterQuery<Steps> {
    /// Private inputs to the existing host evidence projector, scoped to
    /// the registered caller, generation, matter and requested references.
    pub fn foreground_steps(id: Option<&str>, refs: &[String]) -> Self {
        let id = id.map(str::to_owned);
        let refs = refs.to_vec();
        Self::new(move |r| r.foreground_tool_steps(id.as_deref(), &refs))
    }
}

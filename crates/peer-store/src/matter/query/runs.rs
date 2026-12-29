//! Related run, replay and receipt facts must come from one snapshot.
use super::*;

impl MatterQuery<(Option<MatterCommit>, Option<(Value, MatterStoreResult<()>)>)> {
    pub fn dispatch_check(
        id: &str,
        operation: &str,
        request: Value,
        versions: MatterVersions,
    ) -> Self {
        let (id, operation) = (id.to_owned(), operation.to_owned());
        Self::new(move |r| {
            if let Some(commit) = r.replay(&operation, &request)? {
                return Ok((Some(commit), None));
            }
            let doc = r.get(&id)?;
            MatterWrite::verify(&doc, versions)?;
            Ok((None, Some((doc, r.require_first_dispatch(&id)))))
        })
    }
}
impl MatterQuery<Option<(bool, Option<String>)>> {
    pub fn submission_status(id: &str, run: &str, epoch: u64, token: Option<i64>) -> Self {
        let (id, run) = (id.to_owned(), run.to_owned());
        Self::new(move |r| {
            if let Some(token) = token {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);
                if !r.worker_run_lease_is_current(&id, &run, epoch, token, now)? {
                    return Ok(None);
                }
            }
            if r.worker_submission(&id, &run, epoch)?.is_some()
                || (token.is_none() && epoch == 0 && r.has_matter_submission(&id, &run)?)
            {
                return Ok(Some((true, None)));
            }
            Ok(Some((false, r.open_worker_question(&id, &run, epoch)?)))
        })
    }
}
impl MatterQuery<Option<(String, Value, bool)>> {
    pub fn owner_status(session: &str, epoch: u64) -> Self {
        let session = session.to_owned();
        Self::new(move |r| {
            let Some(id) = r.session_owner(&session)? else {
                return Ok(None);
            };
            let doc = r.get(&id)?;
            let available = match r.run(&id, &session, epoch) {
                Ok(_) => true,
                Err(E::NotFound) => false,
                Err(e) => return Err(e),
            };
            Ok(Some((id, doc, available)))
        })
    }
}
impl MatterQuery<Vec<Option<String>>> {
    pub fn owners(sessions: Vec<Option<String>>) -> Self {
        Self::new(move |r| {
            sessions
                .into_iter()
                .map(|s| match s {
                    Some(s) => r.session_owner(&s),
                    None => Ok(None),
                })
                .collect()
        })
    }
}
impl MatterRead<'_> {
    pub fn live_runs_for_session(&self, id: &str, session: &str) -> MatterStoreResult<Vec<Value>> {
        let mut matched = vec![];
        for offset in (0..).step_by(100) {
            let page = self.runs(id, offset, 100, true)?;
            let last = page.len() < 100;
            matched.extend(
                page.into_iter()
                    .filter(|r| r["sessionId"].as_str() == Some(session)),
            );
            if last {
                break;
            }
        }
        Ok(matched)
    }
}

type SidebarRow = (String, Value, bool, Vec<Value>);
impl MatterQuery<Vec<SidebarRow>> {
    pub fn sidebar(ids: Vec<String>) -> Self {
        Self::new(move |r| {
            let mut rows = Vec::with_capacity(ids.len());
            for id in ids {
                let doc = match r.get(&id) {
                    Ok(doc) => doc,
                    Err(E::NotFound) => continue,
                    Err(e) => return Err(e),
                };
                let gate = r.open_gate(&id)?.is_some();
                // The newest history page is not the active set. A long-running
                // sibling can predate arbitrarily many completed runs.
                let mut runs = Vec::new();
                loop {
                    let page = r.runs(&id, runs.len() as u32, 101, true)?;
                    let last = page.len() < 101;
                    runs.extend(page);
                    if last {
                        break;
                    }
                }
                rows.push((id, doc, gate, runs));
            }
            Ok(rows)
        })
    }
}
impl MatterQuery<Vec<Value>> {
    pub fn cleanup_runs(
        matter: &str,
        legacy: Option<Option<String>>,
        preferred: Vec<(String, Option<String>)>,
    ) -> Self {
        let matter = matter.to_owned();
        Self::new(move |r| {
            if let Some(expected) = legacy
                && r.last_cancelled_run(&matter)? != expected
            {
                return Err(E::Unavailable);
            }
            let mut runs = vec![];
            for (id, session) in preferred {
                runs.push(
                    r.run_by_identity(&matter, &id, session.as_deref())?
                        .unwrap_or_else(|| serde_json::json!({"runId":id})),
                );
            }
            for offset in (0..).step_by(100) {
                let page = r.runs(&matter, offset, 100, false)?;
                let last = page.len() < 100;
                runs.extend(page);
                if last {
                    break;
                }
            }
            Ok(runs)
        })
    }
}

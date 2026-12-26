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

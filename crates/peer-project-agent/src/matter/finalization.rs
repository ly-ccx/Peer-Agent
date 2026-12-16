//! Legacy wire shapes derive solely from the exact run result and indexed L anchor.
use super::*;

pub(super) fn projection(
    _read: &MatterRead<'_>,
    doc: &Value,
    run: &Value,
    _home: &Path,
    _card: Option<&str>,
    _read_reply: bool,
) -> Result<Option<Value>> {
    if !activity::protected_history(doc) || run["resultId"].is_null() {
        return Ok(None);
    }
    let result = run["resultId"].as_str().ok_or_else(invalid)?;
    let kind = match run["finalizationStatus"].as_str() {
        Some("completed") if run["replyMessageId"].is_string() => "completed",
        Some("completed" | "pending") => "pending",
        Some("running") => "running",
        Some("no_reply") => "no_reply",
        Some("superseded") => "superseded",
        Some("failed") => "exhausted",
        Some("unknown") => "unknown",
        _ => return Err(MatterError::Rejected("UPGRADE_REQUIRED")),
    };
    let mut state = json!({"kind":kind,"resultId":result,"resultRevision":result,
        "sessionId":run["sessionId"],"followUpEpoch":run["followUpEpoch"],
        "expectedVersion":run["resultVersion"],"canRetry":kind=="exhausted"});
    if kind == "running"
        && let Some(at) = run["finalizationStartedAt"].as_str()
    {
        state["startedAt"] = json!(at);
    }
    if kind == "completed" {
        state["replyMessageId"] = run["replyMessageId"].clone();
        state["summary"] = json!(candidate_review::safe_excerpt(
            run["finalizationSummary"].as_str().unwrap_or_default()
        ));
    } else if kind == "exhausted" {
        state["actionId"] = json!(format!("retry_finalization-{result}"));
        state["lastErrorCode"] = run["finalizationFailure"]["causeCode"].clone();
    }
    Ok(Some(state))
}

impl MatterService {
    pub(super) fn project_finalization(
        &self,
        read: &MatterRead<'_>,
        doc: &Value,
        run: &mut Value,
    ) -> Result<()> {
        if !activity::protected_history(doc) {
            return Ok(());
        }
        if let Some(state) = projection(read, doc, run, &self.home, None, true)? {
            if state["kind"] == "exhausted" {
                run["exhaustedWake"] = state.clone();
            }
            run["finalizationState"] = state;
        }
        if let Some(row) = read
            .latest_matter_artifacts(matter_id(doc)?)?
            .into_iter()
            .filter(|r| r.kind == "report" && run["sessionId"] == r.run_id && r.bytes > 0)
            .max_by_key(|r| r.version)
        {
            run["reportPath"] = json!(row.relative_path);
        } else if (run["verificationV2"]["delivery_validity"] == "valid"
            || run["deliveryValidity"] == "valid")
            && let Some(session) = run["sessionId"].as_str()
        {
            let path = format!("runs/{session}/report.md");
            if peer_store::MatterFiles::new(&self.home)
                .read_artifact_slice(matter_id(doc)?, &path, 0, 1)
                .is_ok_and(|file| file.total_bytes > 0)
            {
                run["reportPath"] = json!(path);
            }
        }
        Ok(())
    }
}
pub(crate) fn verification_reply(home: &Path, read: &MatterRead<'_>, doc: &Value) -> Option<Value> {
    let id = matter_id(doc).ok()?;
    let run = read.runs(id, 0, 1, false).ok()?.into_iter().next()?;
    if run["hostStatus"] != "verification_failed" {
        return None;
    }
    projection(read, doc, &run, home, None, true)
        .ok()?
        .filter(|state| state["kind"] == "completed")
}

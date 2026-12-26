//! Legacy wire shapes derive solely from the exact run result and indexed L anchor.
use super::*;

pub(super) fn projected(doc: &Value, run: &Value) -> Result<Option<Value>> {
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
        read: &peer_store::matter::DetailSnapshot,
        doc: &Value,
        run: &mut Value,
    ) -> Result<()> {
        if !activity::protected_history(doc) {
            return Ok(());
        }
        if let Some(state) = projected(doc, run)? {
            if state["kind"] == "exhausted" {
                run["exhaustedWake"] = state.clone();
            }
            run["finalizationState"] = state;
        }
        if let Some(row) = read
            .summary()
            .latest_artifacts
            .iter()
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
pub(crate) fn verification_reply(doc: &Value, run: &Value) -> Option<Value> {
    if run["hostStatus"] != "verification_failed" {
        return None;
    }
    projected(doc, run)
        .ok()?
        .filter(|state| state["kind"] == "completed")
}

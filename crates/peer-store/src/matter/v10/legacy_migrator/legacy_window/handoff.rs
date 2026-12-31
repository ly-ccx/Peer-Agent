//! Optional presentation evidence. Never infer delivery, tool safety or a
//! retry from a model failure. Missing or stale records leave the original
//! failure intact.
use super::*;
use peer_protocol::projection::{FailureSubjectV1, FailureV1, HandoffIssue};
use std::collections::HashMap;

impl InteractionSnapshot<'_> {
    pub fn handoff_issues(
        &self,
        inputs: &[(&str, &str)],
    ) -> Result<HashMap<String, (String, HandoffIssue)>> {
        let mut found = HashMap::new();
        if inputs.is_empty() {
            return Ok(found);
        }
        if inputs.len() > 100 {
            return Err(Error::Invalid);
        }
        let mut query = self.tx.prepare_cached(
            "SELECT a.input_ref, a.attempt_id, a.model_turn_id, a.diagnostic_json,
                    a.failure_stage, a.failure_cause_code, r.digest, r.record_json
             FROM json_each(?1) request
             CROSS JOIN input_admissions i
             JOIN turn_attempts a USING(logical_conversation_id,input_id,input_ref)
             JOIN foreground_execution_state s USING(logical_conversation_id,generation,attempt_id)
             JOIN foreground_execution_records r USING(logical_conversation_id,generation,attempt_id,turn_id)
             WHERE i.logical_conversation_id=?2 AND i.input_id=request.value->>0 AND i.input_ref=request.value->>1
               AND i.binding_json->>'bot'=?3 AND a.input_ref NOT LIKE 'archive:%'
               AND a.attempt_kind='foreground' AND a.state='failed'
               AND likely(a.superseded_by_attempt_id IS NULL) AND a.timeline_message_id IS NULL
               AND a.diagnostic_json IS NOT NULL AND a.failure_cause_code IS NOT NULL
               AND a.failure_stage IS NOT NULL AND s.phase='closed' AND s.turn_id=a.model_turn_id
               AND r.record_id=('handoff-issue:'||s.turn_id) AND r.record_json IS NOT NULL",
        )?;
        let refs = serde_json::to_string(inputs).map_err(|_| Error::Invalid)?;
        let mut rows = query.query(params![refs, self.logical, self.bot])?;
        while let Some(row) = rows.next()? {
            let attempt: String = row.get(1)?;
            let turn: String = row.get(2)?;
            let diag: String = row.get(3)?;
            let stage: String = row.get(4)?;
            let cause: String = row.get(5)?;
            let digest: String = row.get(6)?;
            let raw: String = row.get(7)?;
            if hash(raw.as_bytes()) == digest
                && let Ok(failure) = serde_json::from_str::<FailureV1>(&diag)
                && let f = failure.fields()
                && matches!(&f.subject,FailureSubjectV1::Attempt{attempt_id} if attempt_id==&attempt)
                && f.failure_stage.as_str() == stage
                && f.cause_code.as_str() == cause
                && let Ok(info) = serde_json::from_str::<Value>(&raw)
                && info["kind"] == "execution_progress"
                && info["turnId"] == turn
                && info["id"] == format!("handoff-issue:{turn}")
                && let Ok(issue) =
                    serde_json::from_value::<HandoffIssue>(info["handoffIssue"].clone())
            {
                found.insert(row.get(0)?, (f.diagnostic_id.clone(), issue));
            }
        }
        Ok(found)
    }
}

//! A verified explanation for the displayed input, independent of retry authority.
//! Only public message IDs, diagnostics IDs and terminal counts leave the snapshot.
use super::*;
use peer_protocol::projection::{
    CauseCode, FailureStage, FailureSubjectV1, FailureV1, ToolStepCounts,
};
use std::collections::HashMap;

pub struct ProtectedCommandStop {
    pub diagnostic_id: String,
    pub tool_steps: Option<ToolStepCounts>,
    pub command_block: Option<peer_protocol::projection::CommandBlockDetail>,
}

impl InteractionSnapshot<'_> {
    /// Bound the read to the (input_id, message_id) pairs on one visible page.
    pub fn protected_command_stops(
        &self,
        inputs: &[(&str, &str)],
    ) -> Result<HashMap<String, ProtectedCommandStop>> {
        let mut stops = HashMap::new();
        if inputs.is_empty() {
            return Ok(stops);
        }
        if inputs.len() > 100 {
            return Err(Error::Invalid);
        }
        // Most attempts have no successor. Prefer the conversation/input index
        // over walking all unsuperseded attempts once per message.
        let mut query = self.tx.prepare_cached(
            "SELECT a.input_ref, a.attempt_id, a.model_turn_id, a.diagnostic_json, r.digest, r.record_json
             FROM json_each(?1) request
             CROSS JOIN input_admissions i
             JOIN turn_attempts a USING(logical_conversation_id, input_id, input_ref)
             JOIN foreground_execution_state s USING(logical_conversation_id, generation, attempt_id)
             JOIN foreground_execution_records r USING(logical_conversation_id, generation, attempt_id, turn_id)
             WHERE i.logical_conversation_id=?2 AND i.input_id=request.value->>0 AND i.input_ref=request.value->>1
               AND i.binding_json->>'bot'=?3 AND i.binding_json->>'$.binding.kind'='acp'
               AND i.binding_json->>'$.locked.kind'='acp' AND a.input_ref NOT LIKE 'archive:%'
               AND a.attempt_kind='foreground' AND a.state='failed' AND a.retryable=0
               AND likely(a.superseded_by_attempt_id IS NULL) AND a.timeline_message_id IS NULL
               AND a.failure_stage='acp_turn' AND a.failure_cause_code='ADMISSION_DENIED'
               AND a.diagnostic_json IS NOT NULL AND s.phase='closed' AND s.turn_id=a.model_turn_id
               AND r.record_id=s.turn_id AND r.record_json IS NOT NULL",
        )?;
        let refs = serde_json::to_string(inputs).map_err(|_| Error::Invalid)?;
        let mut rows = query.query(params![refs, self.logical, self.bot])?;
        while let Some(row) = rows.next()? {
            let attempt: String = row.get(1)?;
            let turn: String = row.get(2)?;
            let diagnostic: String = row.get(3)?;
            let digest: String = row.get(4)?;
            let raw: String = row.get(5)?;
            if hash(raw.as_bytes()) == digest
                && let Ok(end) = serde_json::from_str(&raw)
                && let Some(stop) = protected_stop(&attempt, &turn, &diagnostic, &end)
            {
                stops.insert(row.get(0)?, stop);
            }
        }
        Ok(stops)
    }
}

pub(in crate::matter::v10) fn protected_stop(
    attempt: &str,
    turn: &str,
    diagnostic: &str,
    end: &Value,
) -> Option<ProtectedCommandStop> {
    let failure: FailureV1 = serde_json::from_str(diagnostic).ok()?;
    let f = failure.fields();
    if !matches!(&f.subject, FailureSubjectV1::Attempt{attempt_id} if attempt_id == attempt)
        || f.failure_stage != FailureStage::AcpTurn
        || f.cause_code != CauseCode::AdmissionDenied
        || f.stop_confirmed != Some(true)
        || f.retryable
    {
        return None;
    }
    let meta = &end["meta"];
    let stop = &meta["externalInterruption"];
    let reason = &meta["diagnostic"];
    if end["kind"] != "agent_turn"
        || end["turnKind"] != "user"
        || end["id"] != turn
        || end["turnId"] != turn
        || end["role"] != "assistant"
        || end["content"] != ""
        || meta["externalFailureCode"] != "acp_permission_interrupted"
        || stop["engine"] != "acp"
        || stop["stopConfirmed"] != true
        || serde_json::from_value::<FailureV1>(stop["failure"].clone())
            .ok()?
            .fields()
            != f
        || reason["denialReasonCode"] != "protected_command_denied"
        || reason["deniedTool"] != "command"
        || reason["deniedTargetCategory"] != "command_policy"
    {
        return None;
    }
    // Other calls in the same parallel batch can finish after the denial.
    let rounds = end["rounds"].as_array()?;
    let calls = rounds
        .iter()
        .filter_map(|round| round["toolCalls"].as_array())
        .flatten();
    let mut matched = false;
    let mut counts = rounds
        .iter()
        .all(|round| round["toolCalls"].is_array())
        .then(ToolStepCounts::default);
    for call in calls {
        matched |= call["effectStatus"] == "denied"
            && call["result"]["denial"] == *reason
            && call["name"]
                .as_str()
                .is_some_and(|name| !name.is_empty() && reason["deniedToolName"] == name);
        // Do not count incomplete observations as failures, or report a partial
        // tally as a complete one when an older record has unknown statuses.
        if let Some(steps) = &mut counts {
            match call["effectStatus"].as_str() {
                Some("success") => steps.succeeded += 1,
                Some("denied") => steps.denied += 1,
                Some("failed") => steps.failed += 1,
                _ => counts = None,
            }
        }
    }
    matched.then(|| ProtectedCommandStop {
        diagnostic_id: f.diagnostic_id.clone(),
        tool_steps: counts,
        command_block: serde_json::from_value(reason["commandBlock"].clone()).ok(),
    })
}

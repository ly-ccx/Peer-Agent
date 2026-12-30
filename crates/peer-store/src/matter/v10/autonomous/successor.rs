//! The live parent may itself hand off the same matter before finishing.
//! Only that exact operation explains an active-run change. It never serves
//! as a reply, a quiet disposition, or permission to claim the successor.
use super::*;

pub(super) fn activated_by_wake(
    db: &Connection,
    f: Fence,
    logical: &str,
    attempt: &str,
    wake: &Value,
    active: &str,
) -> Result<bool> {
    let matter = wake["sourceMatterId"].as_str().ok_or(Error::Fenced)?;
    let previous = wake["sourceRunId"].as_str().ok_or(Error::Fenced)?;
    let op: Option<String> = db
        .query_row(
            "SELECT s.operation FROM matter_successors s
         JOIN dispatch_preparations p ON p.scope=s.scope AND p.operation_id=s.operation
             AND p.run_id=s.successor AND p.principal='worker-prepare' AND p.state='committed'
         JOIN matter_runs n USING(scope,matter_id,run_id,brief_revision)
         JOIN control_operations o ON o.scope=p.scope AND o.principal=p.principal
             AND o.operation_id=p.operation_id AND o.subject_id=p.matter_id
         WHERE s.phase='activated' AND s.scope=? AND s.previous=? AND s.successor=?
           AND p.matter_id=? AND p.generation=? AND o.state='committed'
           AND o.method='prepare_worker' AND o.receipt_json->>'runId'=n.run_id
           AND o.receipt_json->>'contractDigest'=n.contract_digest",
            params![f.workspace, previous, active, matter, f.generation],
            |row| row.get(0),
        )
        .optional()?;
    let Some(op) = op else { return Ok(false) };
    // Use the host's private tool result, not the model's text or the mere
    // existence of a new worker. A duplicate operation is not a new handoff.
    let mut records = db.prepare(
        "SELECT e.record_json,e.digest FROM foreground_execution_records e
         JOIN turn_attempts a USING(logical_conversation_id,attempt_id)
         JOIN input_admissions i ON i.input_id=a.input_id AND i.input_ref=a.input_ref
             AND i.logical_conversation_id=e.logical_conversation_id AND i.generation=e.generation
         WHERE e.logical_conversation_id=? AND e.attempt_id=? AND e.turn_id=a.model_turn_id
           AND a.attempt_kind='foreground' AND a.superseded_by_attempt_id IS NULL
           AND e.record_json->>'kind'='direct_tool_step' AND e.record_json->>'turnId'=e.turn_id
           AND EXISTS(SELECT 1 FROM json_each(e.record_json,'$.segments') seg
                      WHERE seg.value->>'$.args.operationId'=?)",
    )?;
    let mut rows = records.query(params![logical, attempt, op])?;
    while let Some(row) = rows.next()? {
        let raw: String = row.get(0)?;
        if hash(raw.as_bytes()) != row.get::<_, String>(1)? {
            return Err(Error::DigestConflict);
        }
        let record: Value = serde_json::from_str(&raw)?;
        if matches_receipt(&record, matter, &op, active) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn matches_receipt(record: &Value, matter: &str, op: &str, active: &str) -> bool {
    let Some(parts) = record["segments"].as_array() else {
        return false;
    };
    parts.iter().any(|call| {
        let result = &call["result"];
        let output = &result["output"];
        let evidence = &result["evidence"];
        let Some(id) = call["toolCallId"].as_str().filter(|s| !s.is_empty()) else {
            return false;
        };
        call["type"] == "tool-call"
            && call["args"]["operationId"] == op
            && call["args"]["matterId"] == matter
            && result["toolCallId"] == id
            && result["capabilityId"] == "local.matter.handoff_run"
            && result["status"] == "success"
            && output["ok"] == true
            && output["deduped"] == false
            && output["matterId"] == matter
            && output["runId"] == active
            && evidence["toolCallId"] == id
            && evidence["evidenceId"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
            && evidence["permissionGrantId"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
            && record["permissionGrants"].as_array().is_some_and(|grants| {
                grants.iter().any(|grant| {
                    grant["toolCallId"] == id
                        && grant["granted"] == true
                        && grant["scope"] == result["capabilityId"]
                        && grant["grantId"] == evidence["permissionGrantId"]
                })
            })
    })
}

//! A stopped agent is not, by itself, proof that all of its work settled.
//! Match the private terminal calls to the host's start/end journal by ID.
//! Neither the command string nor an assistant's description is an authority.
use super::*;
use peer_protocol::ConversationExecution;
use std::collections::HashMap;

pub(super) fn classify(
    db: &Connection,
    attempt: &str,
    logical: &str,
    bot: &str,
    workspace: &str,
) -> Result<RecordedRetryKind> {
    let (turn, diagnostic, coordination, revision, raw, digest, has_effect) = db.query_row(
        "SELECT s.turn_id,a.diagnostic_json,s.coordination_json,s.revision,r.record_json,r.digest,
                EXISTS(SELECT 1 FROM effect_proofs WHERE attempt_id=?1)
           FROM turn_attempts a
           JOIN input_admissions i USING(logical_conversation_id,input_id,input_ref)
           JOIN foreground_execution_state s USING(logical_conversation_id,generation,attempt_id)
           JOIN foreground_execution_records r USING(logical_conversation_id,generation,attempt_id,turn_id)
          WHERE a.attempt_id=?1 AND a.logical_conversation_id=?2 AND i.binding_json->>'bot'=?3
            AND i.binding_json->>'$.binding.kind'='acp' AND i.binding_json->>'$.locked.kind'='acp'
            AND a.attempt_kind='foreground' AND a.state='failed' AND a.retryable=0
            AND a.input_ref NOT LIKE 'archive:%' AND a.timeline_message_id IS NULL
            AND a.failure_stage='acp_turn' AND a.failure_cause_code='ADMISSION_DENIED'
            AND a.lease_owner IS NULL AND a.lease_until IS NULL AND a.diagnostic_json IS NOT NULL
            AND s.phase='closed' AND s.turn_id=a.model_turn_id AND r.record_id=s.turn_id
            AND r.record_json IS NOT NULL
            AND NOT EXISTS(SELECT 1 FROM execution_turns WHERE attempt_id=?1 AND turn_id<>s.turn_id)
            AND NOT EXISTS(SELECT 1 FROM foreground_execution_records x WHERE x.attempt_id=?1
                    AND (x.generation<>s.generation OR x.logical_conversation_id<>?2 OR x.turn_id<>s.turn_id
                        OR x.record_json IS NULL OR x.record_json->>'observationGap'=1
                        OR (x.record_json->>'kind'='direct_tool_step' AND
                            (x.record_json->>'capabilityId' IS NOT NULL OR x.record_json->>'dispatchOutcome' IS NOT NULL))))
            AND NOT EXISTS(SELECT 1 FROM foreground_user_stops WHERE attempt_id=?1)
            AND NOT EXISTS(SELECT 1 FROM foreground_children WHERE attempt_id=?1)
            AND NOT EXISTS(SELECT 1 FROM foreground_approvals WHERE attempt_id=?1 AND phase<>'closed')
            AND NOT EXISTS(SELECT 1 FROM effect_proofs WHERE attempt_id=?1
                    AND (confirmed<>1 OR trim(operation_ref)='' OR trim(evidence_ref)=''))",
        params![attempt,logical,bot],
        |r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,
              r.get::<_,u64>(3)?, r.get::<_,String>(4)?,r.get::<_,String>(5)?,r.get::<_,bool>(6)?)),
    ).optional()?.ok_or(Error::Fenced)?;
    let run: ConversationExecution = serde_json::from_str(&coordination)?;
    if hash(raw.as_bytes()) != digest
        || !foreground_state::closed(&run)
        || run.revision != revision
        || run.identity.conversation_id != logical
        || run.identity.stream_id != turn
        || run.attribution["workspaceId"] != workspace
    {
        return Err(Error::Fenced);
    }
    let end: Value = serde_json::from_str(&raw)?;
    let proof = &end["meta"]["driverStopProof"];
    if proof["stopped"] != true
        || proof["pid"].as_u64().is_none_or(|v| v == 0)
        || proof["startIdentity"].as_str().is_none_or(str::is_empty)
        || legacy_window::protected_stop(attempt, &turn, &diagnostic, &end)
            .is_none_or(|stop| stop.tool_steps.is_none())
    {
        return Err(Error::Fenced);
    }

    // Remove both observations as each terminal call consumes its pair.
    // Duplicates, orphaned observations and truncated histories fail closed.
    let mut journal = effects(db, attempt, &turn)?;
    let mut confirm = has_effect;
    for round in end["rounds"].as_array().ok_or(Error::Fenced)? {
        for call in round["toolCalls"].as_array().ok_or(Error::Fenced)? {
            let id = call["toolCallId"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or(Error::Fenced)?;
            let key = hash(json!([turn, id]).to_string().as_bytes());
            let start = journal
                .remove(&format!("effect:{key}:start"))
                .ok_or(Error::Fenced)?;
            let finish = journal
                .remove(&format!("effect:{key}:end"))
                .ok_or(Error::Fenced)?;
            let status = &call["effectStatus"];
            let result = &call["result"];
            let started = call["startedAtMs"].as_u64().ok_or(Error::Fenced)?;
            let ended = call["endedAtMs"].as_u64().ok_or(Error::Fenced)?;
            if start["externalToolKey"] != key
                || finish["externalToolKey"] != key
                || start["terminal"] != false
                || finish["terminal"] != true
                || finish["capabilityId"] != ""
                || result["status"] != *status
                || result["ok"] != (status == "success")
                || call["dispatchOutcome"] == "unknown"
                || call["observationGap"] == true
                || call["durationMs"] != ended.checked_sub(started).ok_or(Error::Fenced)?
            {
                return Err(Error::Fenced);
            }
            let cap = start["capabilityId"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or(Error::Fenced)?;
            if status == "denied" {
                if result["denial"] != end["meta"]["diagnostic"]
                    || call["name"] != result["denial"]["deniedToolName"]
                {
                    return Err(Error::Fenced);
                }
            } else {
                confirm |= !foreground_effects::read_only(cap);
            }
        }
    }
    if !journal.is_empty() {
        return Err(Error::Fenced);
    }
    Ok(if confirm {
        RecordedRetryKind::ConfirmEffects
    } else {
        RecordedRetryKind::Direct
    })
}

fn effects(db: &Connection, attempt: &str, turn: &str) -> Result<HashMap<String, Value>> {
    let mut query = db.prepare_cached(
        "SELECT record_id,record_json,digest FROM foreground_execution_records
         WHERE attempt_id=? AND (record_id LIKE 'effect:%' OR record_json->>'externalToolKey' IS NOT NULL)",
    )?;
    let mut rows = query.query([attempt])?;
    let mut journal = HashMap::new();
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let raw = row.get::<_, Option<String>>(1)?.ok_or(Error::Fenced)?;
        let entry: Value = serde_json::from_str(&raw)?;
        if hash(raw.as_bytes()) != row.get::<_, String>(2)?
            || entry["id"] != id
            || entry["kind"] != "execution_progress"
            || entry["turnId"] != turn
            || entry["observationGap"] == true
            || journal.insert(id, entry).is_some()
        {
            return Err(Error::Fenced);
        }
    }
    Ok(journal)
}

//! Evidence is resolved against the same snapshot as the candidate. A direct
//! review cannot use the private tool records of an unbound foreground turn.
use super::*;
use crate::matter::{MatterRead, MatterStoreError as E, MatterStoreResult as Stored};

impl MatterRead<'_> {
    pub fn logical_input_origin(&self, source: &str) -> Stored<Option<String>> {
        let row:Option<(String,String,String)>=self.db.query_row("SELECT l.logical_conversation_id,o.payload_json,o.payload_digest FROM logical_conversations l JOIN input_admissions i USING(logical_conversation_id)
        JOIN timeline_outbox o ON o.target_logical_conversation_id=l.logical_conversation_id AND o.deterministic_message_id=i.input_ref
        WHERE l.workspace_id=? AND l.bot_id=(SELECT bot FROM caller) AND i.input_ref=? AND o.entity_kind='input' AND o.purpose='input' AND i.binding_json->>'bot'=l.bot_id",params![self.scope,source],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        Ok(row
            .filter(|(_, raw, digest)| hash(raw.as_bytes()) == *digest)
            .map(|(l, _, _)| l))
    }

    pub fn blocking_task_command(&self, id: &str) -> Stored<Option<bool>> {
        Ok(self.db.query_row("SELECT max(a.state='effect_unknown') FROM matters m JOIN turn_attempts a USING(logical_conversation_id)
           LEFT JOIN timeline_outbox t ON t.target_logical_conversation_id=a.logical_conversation_id AND t.deterministic_message_id=a.input_ref
           WHERE m.scope=? AND m.matter_id=? AND a.attempt_kind='foreground'
           AND (a.state='effect_unknown' OR (a.state IN ('queued','preparing','running','parked','suspended','waiting_children')
           AND (t.payload_json IS NULL OR t.payload_json->>'matterId'=m.matter_id)))",params![self.scope,id],|r|r.get(0))?)
    }

    pub fn require_first_dispatch(&self, id: &str) -> Stored<()> {
        self.require_never_dispatched(id)?;
        if self.db.prepare("SELECT 1 FROM dispatch_preparations WHERE scope=? AND matter_id=? UNION ALL SELECT 1 FROM matter_session_owners WHERE scope=? AND matter_id=?")?.exists(params![self.scope,id,self.scope,id])?{
            return Err(E::OperationConflict)
        }
        Ok(())
    }
    pub fn require_never_dispatched(&self, id: &str) -> Stored<()> {
        if self.db.prepare("SELECT 1 FROM matter_runs WHERE scope=?1 AND matter_id=?2
            UNION ALL SELECT 1 FROM matter_results WHERE workspace_id=?1 AND matter_id=?2
            UNION ALL SELECT 1 FROM historical_session_claims WHERE scope=?1 AND matter_id=?2
            UNION ALL SELECT 1 FROM dispatch_preparations WHERE scope=?1 AND matter_id=?2 AND state='unknown'")?.exists(params![self.scope,id])? {
            return Err(E::OperationConflict)
        }
        Ok(())
    }

    /// Output is private. Callers must project through HostToolEvidence before use.
    pub fn task_tool_steps(
        &self,
        id: &str,
        refs: &[String],
    ) -> Stored<Vec<(String, i64, String, Value)>> {
        self.foreground_tool_steps(Some(id), refs)
    }

    pub fn foreground_tool_steps(
        &self,
        id: Option<&str>,
        refs: &[String],
    ) -> Stored<Vec<(String, i64, String, Value)>> {
        if refs.is_empty() || refs.len() > 100 {
            return Err(E::Invalid);
        }
        let mut q=self.db.prepare("SELECT l.logical_conversation_id,i.generation,r.digest,r.record_json,r.turn_id,
            s.coordination_json,o.payload_digest,o.payload_json
            FROM logical_conversations l LEFT JOIN matters m ON m.matter_id=?2 AND l.workspace_id=m.scope AND l.bot_id=m.owner_bot_id AND l.logical_conversation_id=m.logical_conversation_id
            JOIN turn_attempts a ON a.logical_conversation_id=l.logical_conversation_id
            JOIN input_admissions i ON i.logical_conversation_id=l.logical_conversation_id AND i.input_id=a.input_id AND i.input_ref=a.input_ref
            JOIN timeline_outbox o ON o.target_logical_conversation_id=l.logical_conversation_id AND o.deterministic_message_id=i.input_ref
            JOIN foreground_execution_state s ON s.logical_conversation_id=l.logical_conversation_id AND s.attempt_id=a.attempt_id AND s.turn_id=a.model_turn_id AND s.generation=i.generation
            JOIN foreground_execution_records r ON r.logical_conversation_id=l.logical_conversation_id AND r.attempt_id=a.attempt_id AND r.turn_id=s.turn_id AND r.generation=i.generation
            WHERE l.workspace_id=?1 AND l.bot_id=(SELECT bot FROM caller) AND a.attempt_kind='foreground'
            AND ((a.state='running' AND s.phase='running' AND a.timeline_message_id IS NULL AND a.lease_until>? AND EXISTS(SELECT 1 FROM workspace_writer w WHERE w.workspace_id=l.workspace_id AND w.mode='active' AND w.owner=a.lease_owner AND w.lease_until>?)) OR (a.state='answered' AND s.phase='closed'))
            AND i.generation=coalesce((SELECT max(generation) FROM foreground_boundaries b WHERE b.logical_conversation_id=l.logical_conversation_id),0)
            AND i.binding_json->>'bot'=l.bot_id AND i.binding_json->>'generation'=i.generation
            AND i.binding_json->>'$.binding.kind'='peer' AND o.entity_kind='input' AND o.purpose='input'
            AND ((?2 IS NULL AND o.payload_json->>'matterId' IS NULL) OR (o.payload_json->>'matterId'=m.matter_id AND o.payload_json->>'briefRevision'=m.brief_revision
            AND o.payload_json->>'reopenEpoch'=coalesce(json_array_length(m.brief_json,'$.deliveryHistory'),0)))
            AND r.record_id LIKE 'tool:%' AND r.record_json->>'kind'='direct_tool_step'
            AND EXISTS(SELECT 1 FROM json_each(r.record_json,'$.segments') seg JOIN json_each(?) wanted
                ON wanted.value='tool-result://'||(seg.value->>'toolCallId') OR wanted.value=seg.value->>'$.result.evidence.evidenceRef'
                OR EXISTS(SELECT 1 FROM json_each(seg.value,'$.result.evidence.artifactRefs') ref WHERE ref.value=wanted.value)
                WHERE seg.value->>'$.result.status'='success')")?;
        let now = chrono::Utc::now().timestamp_millis();
        let mut rows = q.query(params![self.scope, id, now, now, json!(refs).to_string()])?;
        let mut result = Vec::new();
        while let Some(r) = rows.next()? {
            let digest: String = r.get(2)?;
            let raw: String = r.get(3)?;
            let turn: String = r.get(4)?;
            let run: peer_protocol::ConversationExecution =
                serde_json::from_str(&r.get::<_, String>(5)?).map_err(|_| E::Invalid)?;
            let step: Value = serde_json::from_str(&raw).map_err(|_| E::Invalid)?;
            if hash(raw.as_bytes()) != digest
                || hash(r.get::<_, String>(7)?.as_bytes()) != r.get::<_, String>(6)?
                || !run.valid()
                || run.identity.stream_id != turn
                || step["turnId"] != turn
                || step["streamId"] != turn
                || step["role"] != "assistant"
                || step["pending"] == true
                || run.pending_tools.iter().any(|p| {
                    step["segments"].as_array().is_some_and(|segments| {
                        segments.iter().any(|s| s["toolCallId"] == p.tool_call_id)
                    })
                })
            {
                return Err(E::Invalid);
            }
            result.push((r.get(0)?, r.get(1)?, digest, step));
        }
        Ok(result)
    }
}

impl crate::matter::MatterWrite<'_> {
    pub fn require_start_command(
        &self,
        id: &str,
        source: &str,
        c: ForegroundExecution,
    ) -> Stored<()> {
        c.check(self.db, false).map_err(|_| E::Invalid)?;
        if c.fence.workspace != self.scope
            || !self
                .db
                .prepare("SELECT 1 FROM turn_attempts WHERE attempt_id=? AND input_ref=?")?
                .exists(params![c.attempt, source])?
        {
            return Err(E::Invalid);
        }
        self.require_direct_command(id, source)?;
        self.require_first_dispatch(id)
    }

    /// A reference alone never grants authority to a different foreground command.
    pub fn require_direct_command(&self, id: &str, source: &str) -> Stored<()> {
        let f = self.fence.ok_or(E::Unavailable)?;
        let l = self.logical_input_origin(source)?.ok_or(E::Invalid)?;
        let valid=self.db.prepare("SELECT 1 FROM turn_attempts a JOIN input_admissions i USING(logical_conversation_id,input_id)
         JOIN timeline_outbox t ON t.target_logical_conversation_id=i.logical_conversation_id AND t.deterministic_message_id=i.input_ref
         JOIN matters m ON m.logical_conversation_id=i.logical_conversation_id AND m.matter_id=t.payload_json->>'matterId'
         WHERE m.scope=? AND m.matter_id=? AND a.logical_conversation_id=? AND a.input_ref=? AND i.input_ref=a.input_ref
         AND m.owner_bot_id=i.binding_json->>'bot' AND m.brief_revision=t.payload_json->>'briefRevision'
         AND coalesce(json_array_length(m.brief_json,'$.deliveryHistory'),0)=t.payload_json->>'reopenEpoch'
         AND i.generation=coalesce((SELECT max(generation) FROM foreground_boundaries b WHERE b.logical_conversation_id=m.logical_conversation_id),0)
         AND a.attempt_kind='foreground' AND a.state='running' AND a.lease_owner=? AND a.lease_until>? AND a.timeline_message_id IS NULL")?.exists(params![self.scope,id,l,source,f.owner,f.now])?;
        if valid { Ok(()) } else { Err(E::Invalid) }
    }
}

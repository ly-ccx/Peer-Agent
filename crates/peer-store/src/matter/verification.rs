//! Gates are bound to the exact originating episode and result.
use super::*;
impl MatterRead<'_> {
    pub fn verification_gate_exists(&self, id: &str, run: &Value) -> MatterStoreResult<bool> {
        // Pre-binding gates have only a creation timestamp. Never use that
        // fallback when the host recorded an explicit run identity.
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM decision_gates g LEFT JOIN matter_activities a
             ON a.matter_id=g.matter_id AND a.kind='decision_asked'
             AND json_extract(a.payload_json,'$.gateId')=g.gate_id
             WHERE g.scope=?1 AND g.matter_id=?2 AND g.created_by_run_id IS NOT NULL
             AND CASE WHEN json_extract(a.payload_json,'$.priorRun') IS NULL
               THEN g.created_at>=?3
               ELSE json_extract(a.payload_json,'$.priorRun.resultRevision')=?3
                AND json_extract(a.payload_json,'$.priorRun.sessionId')=?4
                AND json_extract(a.payload_json,'$.priorRun.followUpEpoch')=?5 END)",
            params![
                self.scope,
                id,
                run["resultRevision"].as_str(),
                run["sessionId"].as_str(),
                run["followUpEpoch"].as_u64()
            ],
            |r| r.get(0),
        )?)
    }

    pub fn answered_gate_for_run(&self, id: &str, run: &Value) -> MatterStoreResult<Option<Value>> {
        self.db.query_row(
            "SELECT json_object('receiptId',o.activity_id,'gateId',json_extract(o.payload_json,'$.gateId'),
            'priorRun',json_extract(o.payload_json,'$.priorRun'))
            FROM matter_activities o JOIN matter_documents m USING(matter_id)
            WHERE m.scope=?1 AND m.matter_id=?2 AND o.kind='decision_answered'
            AND json_extract(o.payload_json,'$.priorRun.sessionId')=?3
            AND json_extract(o.payload_json,'$.priorRun.followUpEpoch')=?4
            AND json_extract(o.payload_json,'$.priorRun.resultRevision')=?5 ORDER BY o.seq DESC LIMIT 1",
            params![self.scope,id,run["sessionId"].as_str(),run["followUpEpoch"].as_u64(),run["resultRevision"].as_str()],
            |r|r.get::<_,String>(0),
        ).optional()?.map(|s|decode(&s)).transpose()
    }
}

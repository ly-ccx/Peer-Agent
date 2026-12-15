//! Verification notifications share the terminal wake's identity. Never reopen
//! a settled worker wake to retry a conversation write.
use super::*;

impl MatterRead<'_> {
    pub fn verification_notifications(
        &self,
        now_ms: i64,
        limit: u32,
    ) -> MatterStoreResult<Vec<OutboxIntent>> {
        if self.version < 2 {
            return Ok(vec![]);
        }
        let mut q=self.db.prepare("SELECT o.id,o.matter_id,o.activity_id,o.kind,o.state,o.payload_json
          FROM matters m JOIN matter_runs r USING(matter_id,scope)
          JOIN matter_outbox o ON o.matter_id=m.matter_id
          WHERE m.scope=?1 AND m.status NOT IN ('delivered','cancelled') AND m.cancel_settling=0
          AND r.session_id=json_extract(m.document,'$.activeRunId')
          AND r.rowid=(SELECT max(rowid) FROM matter_runs WHERE matter_id=m.matter_id)
          AND r.state='settled' AND json_extract(r.document,'$.hostStatus')='verification_failed'
          AND json_extract(r.document,'$.briefRevision')=m.brief_revision
          AND o.kind='wake_matter_thread' AND o.state IN ('settled','unknown')
          AND json_extract(o.payload_json,'$.wakeKind')='session_ended'
          AND json_extract(o.payload_json,'$.sessionId')=r.session_id
          AND json_extract(o.payload_json,'$.followUpEpoch')=r.follow_up_epoch
          AND json_extract(o.payload_json,'$.resultRevision')=json_extract(r.document,'$.resultRevision')
          AND coalesce(json_extract(o.payload_json,'$.verificationNotice.state'),'pending')='pending'
          AND coalesce(json_extract(o.payload_json,'$.verificationNotice.nextMs'),0)<=?2
          ORDER BY o.id DESC LIMIT ?3")?;
        let mut rows = q.query(params![self.scope, now_ms, limit])?;
        let mut result = Vec::new();
        while let Some(row) = rows.next()? {
            result.push(OutboxIntent {
                id: row.get(0)?,
                matter_id: row.get(1)?,
                activity_id: row.get(2)?,
                kind: row.get(3)?,
                state: row.get(4)?,
                payload: decode(&row.get::<_, String>(5)?)?,
            });
        }
        Ok(result)
    }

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
            FROM matter_outbox o JOIN matters m USING(matter_id)
            WHERE m.scope=?1 AND m.matter_id=?2 AND o.kind='wake_matter_thread'
            AND json_extract(o.payload_json,'$.wakeKind')='decision_gate_answered'
            AND json_extract(o.payload_json,'$.priorRun.sessionId')=?3
            AND json_extract(o.payload_json,'$.priorRun.followUpEpoch')=?4
            AND json_extract(o.payload_json,'$.priorRun.resultRevision')=?5 ORDER BY o.id DESC LIMIT 1",
            params![self.scope,id,run["sessionId"].as_str(),run["followUpEpoch"].as_u64(),run["resultRevision"].as_str()],
            |r|r.get::<_,String>(0),
        ).optional()?.map(|s|decode(&s)).transpose()
    }
}

impl MatterWrite<'_> {
    pub fn mark_verification_notice(
        &self,
        intent: &OutboxIntent,
        notice: &Value,
    ) -> MatterStoreResult<bool> {
        Ok(self.db.execute("UPDATE matter_outbox SET payload_json=json_set(payload_json,'$.verificationNotice',json(?1))
            WHERE id=?2 AND matter_id=?3 AND activity_id=?4 AND kind='wake_matter_thread' AND state=?5
            AND EXISTS (SELECT 1 FROM matters WHERE scope=?6 AND matter_id=?3)
            AND json_extract(payload_json,'$.verificationNotice') IS json_extract(?7,'$.verificationNotice')",
            params![encode(notice)?,intent.id,intent.matter_id,intent.activity_id,intent.state,self.scope,encode(&intent.payload)?])?==1)
    }
}

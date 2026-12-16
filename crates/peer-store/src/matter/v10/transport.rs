//! External orchestration engines never own a conversation. Correlation
//! receipts are keyed by the leased mailbox item and native session digest.
use super::*;
use crate::matter::{MatterStoreError as E, MatterStoreResult as Stored, MatterWrite};

#[derive(Clone, Serialize)]
pub struct TaskTransport {
    pub workspace: String,
    pub bot: String,
    pub matter: String,
    pub run: String,
    pub epoch: i64,
    pub version: i64,
    pub seq: i64,
    pub generation: i64,
    pub lease_generation: i64,
    pub attempt: String,
}
impl MatterWrite<'_> {
    pub fn record_task_transport(
        &self,
        t: &TaskTransport,
        native: &str,
        driver: &str,
        terminal: Option<&str>,
    ) -> Stored<()> {
        let f = self.fence.ok_or(E::Unavailable)?;
        if native.is_empty() || driver.is_empty() || t.attempt.is_empty() || t.workspace!=self.scope || t.generation!=f.generation ||
           !self.db.prepare("SELECT 1 FROM authorized_run_slots r JOIN matter_documents m USING(scope,matter_id)
           JOIN worker_mailbox b USING(matter_id,run_id,epoch)
           WHERE r.scope=? AND m.owner_bot_id=? AND r.matter_id=? AND r.run_id=? AND r.epoch=? AND r.version=? AND
            b.seq=? AND b.state='leased' AND b.kind IN ('question','settled') AND b.lease_owner=? AND b.lease_generation=? AND b.lease_until>?")?
           .exists(params![self.scope,t.bot,t.matter,t.run,t.epoch,t.version,t.seq,f.owner,t.lease_generation,f.now])? {
            return Err(E::OperationConflict)
        }
        let session = hash(json!([driver, native]).to_string().as_bytes());
        let fingerprint = hash(json!([t, session]).to_string().as_bytes());
        let key = hash(
            json!([t.run, t.epoch, t.seq, t.lease_generation])
                .to_string()
                .as_bytes(),
        );
        if let Some(state) = terminal {
            if !matches!(state, "completed" | "failed" | "interrupted") {
                return Err(E::OperationConflict);
            }
            if self.db.execute("UPDATE control_operations SET state='committed',receipt_json=?,updated_at_ms=? WHERE scope=? AND principal='task-transport'
                 AND operation_id=? AND subject_id=? AND fingerprint=? AND state='unknown'",
                 params![json!({"attemptId":t.attempt,"nativeSessionDigest":session,"terminal":state}).to_string(),f.now,self.scope,key,t.matter,fingerprint])?!=1 {return Err(E::OperationConflict)}
        } else {
            // An engine that reuses a native session is rejected before the
            // request is sent, even for another mail or after a host restart.
            for (principal, operation, state, receipt) in [
                (
                    "task-native",
                    &session,
                    "committed",
                    Some(json!({"request":key}).to_string()),
                ),
                ("task-transport", &key, "unknown", None),
            ] {
                if self.db.execute("INSERT INTO control_operations VALUES(?,?,?,'task_turn',?,?,?,?,?) ON CONFLICT DO NOTHING",
                  params![self.scope,principal,operation,fingerprint,state,t.matter,receipt,f.now])?!=1{return Err(E::OperationConflict)}
            }
        }
        Ok(())
    }
}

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
#[derive(Clone, Serialize)]
pub struct InputTransport {
    pub workspace: String,
    pub bot: String,
    pub logical: String,
    pub matter: Option<String>,
    pub attempt: String,
    pub turn: String,
    pub version: i64,
    pub generation: i64,
    pub lease_generation: i64,
}
#[derive(Clone, Serialize)]
pub struct GateTransport {
    pub workspace: String,
    pub bot: String,
    pub generation: i64,
    pub lease: GateLease,
    pub attempt: String,
}
#[derive(Clone, Serialize)]
pub enum TransportClaim {
    Gate(GateTransport),
    Mail(TaskTransport),
    Input(InputTransport),
}
impl TransportClaim {
    pub fn workspace(&self) -> &str {
        match self {
            Self::Gate(t) => &t.workspace,
            Self::Mail(t) => &t.workspace,
            Self::Input(t) => &t.workspace,
        }
    }
    pub fn matter(&self) -> Option<&str> {
        match self {
            Self::Gate(t) => Some(&t.lease.matter),
            Self::Mail(t) => Some(&t.matter),
            Self::Input(t) => t.matter.as_deref(),
        }
    }
    pub fn attempt(&self) -> &str {
        match self {
            Self::Gate(t) => &t.attempt,
            Self::Mail(t) => &t.attempt,
            Self::Input(t) => &t.attempt,
        }
    }
    pub fn run(&self) -> &str {
        match self {
            Self::Gate(t) => &t.lease.run,
            Self::Mail(t) => &t.run,
            Self::Input(t) => &t.turn,
        }
    }
}
impl MatterWrite<'_> {
    pub fn record_gate_transport(
        &self,
        t: &GateTransport,
        native: &str,
        driver: &str,
        terminal: Option<&str>,
    ) -> Stored<()> {
        let f = self.fence.ok_or(E::Unavailable)?;
        let g = &t.lease;
        if native.is_empty() || driver.is_empty() || t.attempt.is_empty() || t.workspace!=self.scope || t.generation!=f.generation ||
        !self.db.prepare("SELECT 1 FROM current_gate_run r JOIN gate_continuation c USING(gate_id,gate_version,matter_id,run_id)
          JOIN matter_runs m ON m.run_id=r.run_id WHERE r.scope=? AND r.owner_bot_id=? AND r.gate_id=? AND r.gate_version=? AND r.matter_id=?
          AND r.run_id=? AND m.epoch=? AND c.state='leased' AND c.lease_owner=? AND c.lease_generation=? AND c.lease_until=? AND c.lease_until>?")?
        .exists(params![self.scope,t.bot,g.gate,g.gate_version,g.matter,g.run,g.epoch,f.owner,g.generation,g.until,f.now])? { return Err(E::OperationConflict) }
        let key = hash(
            json!(["gate", g.gate, g.gate_version, g.generation])
                .to_string()
                .as_bytes(),
        );
        self.record_episode(t, &g.matter, &t.attempt, &key, (native, driver, terminal))
    }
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
        let key = hash(
            json!([t.run, t.epoch, t.seq, t.lease_generation])
                .to_string()
                .as_bytes(),
        );
        self.record_episode(t, &t.matter, &t.attempt, &key, (native, driver, terminal))
    }
    pub fn record_input_transport(
        &self,
        t: &InputTransport,
        native: &str,
        driver: &str,
        terminal: Option<&str>,
    ) -> Stored<()> {
        let f = self.fence.ok_or(E::Unavailable)?;
        if native.is_empty()||driver.is_empty()||t.workspace!=self.scope||t.generation!=f.generation||
          !self.db.prepare("SELECT 1 FROM turn_attempts a JOIN logical_conversations l USING(logical_conversation_id)
          JOIN input_admissions i USING(logical_conversation_id,input_id) JOIN timeline_outbox o ON o.deterministic_message_id=i.input_ref
          WHERE l.workspace_id=? AND l.bot_id=? AND l.logical_conversation_id=? AND a.attempt_id=? AND a.model_turn_id=?
          AND a.version=? AND a.state='running' AND a.timeline_message_id IS NULL AND a.lease_owner=? AND a.lease_generation=? AND a.lease_until>?
          AND i.binding_json->>'$.locked.instanceId'=? AND o.payload_json->>'matterId' IS ?")?
          .exists(params![self.scope,t.bot,t.logical,t.attempt,t.turn,t.version,f.owner,t.lease_generation,f.now,driver,t.matter])?{
            return Err(E::OperationConflict)
        }
        let key = hash(
            json!(["input", t.attempt, t.turn, t.lease_generation])
                .to_string()
                .as_bytes(),
        );
        self.record_episode(t, &t.attempt, &t.attempt, &key, (native, driver, terminal))
    }
    fn record_episode(
        &self,
        t: impl Serialize,
        subject: &str,
        attempt: &str,
        key: &str,
        (native, driver, terminal): (&str, &str, Option<&str>),
    ) -> Stored<()> {
        let f = self.fence.ok_or(E::Unavailable)?;
        let session = hash(json!([driver, native]).to_string().as_bytes());
        let fingerprint = hash(json!([t, session]).to_string().as_bytes());
        if let Some(state) = terminal {
            if !matches!(state, "completed" | "failed" | "interrupted") {
                return Err(E::OperationConflict);
            }
            if self.db.execute("UPDATE control_operations SET state='committed',receipt_json=?,updated_at_ms=? WHERE scope=? AND principal='task-transport'
                 AND operation_id=? AND subject_id=? AND fingerprint=? AND state='unknown'",
                 params![json!({"attemptId":attempt,"nativeSessionDigest":session,"terminal":state}).to_string(),f.now,self.scope,key,subject,fingerprint])?!=1 {return Err(E::OperationConflict)}
        } else {
            // An engine that reuses a native session is rejected before the
            // request is sent, even for another mail or after a host restart.
            for (principal, operation, state, receipt) in [
                (
                    "task-native",
                    session.as_str(),
                    "committed",
                    Some(json!({"request":key}).to_string()),
                ),
                ("task-transport", key, "unknown", None),
            ] {
                if self.db.execute("INSERT INTO control_operations VALUES(?,?,?,'task_turn',?,?,?,?,?) ON CONFLICT DO NOTHING",
                  params![self.scope,principal,operation,fingerprint,state,subject,receipt,f.now])?!=1{return Err(E::OperationConflict)}
            }
        }
        Ok(())
    }
}

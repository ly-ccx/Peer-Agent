//! ADR 163 isolated host. No public SQL handle or application callback crosses this boundary.
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
mod attempts;
mod bindings;
mod mailbox;
mod maintenance;
mod results;
#[cfg(test)]
mod tests;
mod upgrade;
mod v10_timeline;
pub use attempts::*;
pub use mailbox::*;
pub use maintenance::MaintenanceWriter;
pub use results::*;
pub use upgrade::upgrade_v9_to_v10_candidate;
pub use v10_timeline::deterministic_message_id;

#[derive(Debug)]
pub enum Error {
    Sql(rusqlite::Error),
    Io(std::io::Error),
    Version(i64),
    Corrupt,
    Fenced,
    OperationConflict,
    Conflict,
    Invalid,
    Unknown,
    Replay(String),
    EvidenceConflict,
    DigestConflict,
    DeadLetter,
}
impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sql(e)
    }
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<serde_json::Error> for Error {
    fn from(_: serde_json::Error) -> Self {
        Self::Invalid
    }
}
pub type Result<T> = std::result::Result<T, Error>;
fn one(count: usize) -> Result<()> {
    if count == 1 {
        Ok(())
    } else {
        Err(Error::Conflict)
    }
}
fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn id() -> String {
    uuid::Uuid::new_v4().to_string()
}
fn version(db: &Connection) -> Result<()> {
    let n = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if n != 10 {
        return Err(Error::Version(n));
    }
    Ok(())
}
#[derive(Clone, Copy)]
pub struct Fence<'a> {
    pub workspace: &'a str,
    pub owner: &'a str,
    pub generation: i64,
    pub now: i64,
}
impl Fence<'_> {
    fn check(self, db: &Connection) -> Result<()> {
        version(db)?;
        if !db.prepare("SELECT 1 FROM workspace_writer WHERE workspace_id=? AND owner=? AND generation=? AND
          mode='active' AND lease_until>?")?.exists(params![
            self.workspace,
            self.owner,
            self.generation,
            self.now
        ])? {
            return Err(Error::Fenced);
        }
        Ok(())
    }
    fn advance(self, db: &Connection) -> Result<()> {
        one(db.execute(
            "UPDATE workspace_writer SET projection_seq=projection_seq+1 WHERE workspace_id=? AND owner=? AND
              generation=? AND mode='active' AND lease_until>?",
            params![self.workspace, self.owner, self.generation, self.now],
        )?)
    }
}
#[derive(Clone, Copy)]
pub struct Operation<'a> {
    pub fence: Fence<'a>,
    pub key: &'a str,
}
impl Operation<'_> {
    pub fn scoped(self) -> String {
        hash(
            json!([self.fence.workspace, self.key])
                .to_string()
                .as_bytes(),
        )
    }
}
pub struct MatterKernelV10 {
    db: Connection,
    root: PathBuf,
    _guard: std::fs::File,
}
impl MatterKernelV10 {
    /// A dedicated directory owns both the candidate and its timeline files.
    pub fn open_isolated(root: &Path) -> Result<Self> {
        let guard = cutover::writer_guard(root)?;
        let path = root.join("candidate.sqlite");
        if !path.try_exists()? {
            upgrade_v9_to_v10_candidate(None, &path)?;
        }
        let db = upgrade::connect(&path)?;
        upgrade::validate(&db)?;
        // REPLACE implicitly deletes its conflicting row. Recursive triggers cover that
        // path too. Only the separately opened erasure transaction may remove history.
        db.execute_batch(
            "PRAGMA recursive_triggers=ON;
            CREATE TEMP TRIGGER keep_result BEFORE DELETE ON main.matter_results
            BEGIN SELECT RAISE(ABORT,'immutable_result'); END;
            CREATE TEMP TRIGGER keep_run BEFORE DELETE ON main.matter_runs
            BEGIN SELECT RAISE(ABORT,'immutable_run'); END;
            CREATE TEMP TRIGGER keep_activity BEFORE DELETE ON main.matter_activities
            BEGIN SELECT RAISE(ABORT,'immutable_activity'); END;",
        )?;
        Ok(Self {
            db,
            root: root.to_owned(),
            _guard: guard,
        })
    }
    /// Isolated fixture admission only. Never replace an existing owner.
    pub fn initialize_workspace(&mut self, f: Fence<'_>, until: i64, bot: &str) -> Result<String> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        version(&tx)?;
        if until <= f.now || [f.workspace, f.owner, bot].contains(&"") {
            return Err(Error::Invalid);
        }
        tx.execute(
            "INSERT INTO workspace_writer(workspace_id,generation,owner,lease_until,mode)
          VALUES(?,?,?,?,'active')",
            params![f.workspace, f.generation, f.owner, until],
        )?;
        let l = id();
        tx.execute("INSERT INTO logical_conversations(logical_conversation_id,workspace_id,bot_id) VALUES(?,?,?)", params![l, f.workspace, bot])?;
        tx.execute("INSERT INTO
          conversation_segments(logical_conversation_id,segment_no,segment_id,manifest_ref,first_seq,state)
          VALUES(?,0,?,'manifest',1,'active')", params![l, id()])?;
        tx.commit()?;
        Ok(l)
    }
    fn write_tx(
        &mut self,
        op: Operation,
        method: &str,
        matter: Option<&str>,
        args: impl Serialize,
        apply: impl FnOnce(&Connection) -> Result<String>,
    ) -> Result<String> {
        let f = op.fence;
        if op.key.is_empty() {
            return Err(Error::Invalid);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        f.check(&tx)?;
        let digest =
            Sha256::digest(serde_json::to_vec(&(f.workspace, method, matter, args))?).to_vec();
        if let Some((old, receipt)) = tx
            .query_row("SELECT fingerprint,receipt_json FROM matter_idempotency WHERE scope=? AND operation_id=?", params![f.workspace, op.key], |r| {
                Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, String>(1)?))
            })
            .optional()?
        {
            if old != digest {
                return Err(Error::OperationConflict);
            }
            return Ok(serde_json::from_str(&receipt)?);
        }
        let receipt = match apply(&tx) {
            Err(Error::EvidenceConflict) => {
                f.advance(&tx)?;
                tx.commit()?;
                return Err(Error::EvidenceConflict);
            }
            other => other?,
        };
        if let Some(m) = matter {
            one(tx.execute(
                "UPDATE matters SET activity_seq=activity_seq+1 WHERE matter_id=? AND scope=?",
                params![m, f.workspace],
            )?)?;
            tx.execute(
                "INSERT INTO
                  matter_activities(activity_id,matter_id,seq,kind,actor_kind,body,payload_json,operation_id,created_at,projection_kind)
                  SELECT ?,matter_id,activity_seq,?,'host','',?,?,?,? FROM matters WHERE matter_id=?",
                params![
                    id(),
                    if method == "settle" {
                        "run_settled"
                    } else {
                        "comment"
                    },
                    json!({"ref":receipt}).to_string(),
                    op.key,
                    crate::lease::stamp(f.now).map_err(|_| Error::Invalid)?,
                    method,
                    m
                ],
            )?;
        }
        tx.execute(
            "INSERT INTO matter_idempotency VALUES(?,?,?,?,?)",
            params![
                f.workspace,
                op.key,
                matter.unwrap_or(""),
                digest,
                serde_json::to_string(&receipt)?
            ],
        )?;
        f.advance(&tx)?;
        tx.commit()?;
        Ok(receipt)
    }
}

impl MatterKernelV10 {
    /// Seed a new task and its first live lease in the isolated host.
    pub fn initialize_run(
        &mut self,
        op: Operation,
        logical: &str,
        run: Run,
        session: &str,
        contract: &Value,
        ttl_ms: i64,
    ) -> Result<String> {
        self.write_tx(
            op,
            "initialize_run",
            Some(run.matter),
            (logical, run, session, contract, ttl_ms),
            |db| {
                if run.version != 1 || ttl_ms <= 0 || [run.matter, run.run, session].contains(&"") {
                    return Err(Error::Invalid);
                }
                let f = op.fence;
                let delivery = contract["deliveryContract"]
                    .as_str()
                    .ok_or(Error::Invalid)?;
                let number: i64 = db.query_row("INSERT INTO matter_numbers VALUES(?,1) ON CONFLICT(scope) DO UPDATE SET last_number=last_number+1
                  RETURNING last_number", [f.workspace], |row| row.get(0))?;
                one(db.execute(
                    "INSERT INTO matters(matter_id,scope,owner_bot_id,logical_conversation_id,number,brief_revision,brief_json,status,delivery_contract,changed_at,created_at,active_run_id) SELECT ?,workspace_id,bot_id,logical_conversation_id,?,1,'{}','in_progress',?,?,?,? FROM logical_conversations WHERE logical_conversation_id=? AND workspace_id=?",
                    params![
                        run.matter,
                        number,
                        delivery,
                        f.now,
                        f.now,
                        run.run,
                        logical,
                        f.workspace
                    ],
                )?)?;
                db.execute(
                    "INSERT INTO matter_session_owners VALUES(?,?,?)",
                    params![f.workspace, session, run.matter],
                )?;
                let body = contract.to_string();
                db.execute(
                    "INSERT INTO matter_runs VALUES(?,?,?,1,?,?,1,?,?,?,?,?,'running',1,?,NULL)",
                    params![
                        run.run,
                        f.workspace,
                        run.matter,
                        session,
                        run.epoch,
                        contract["executionMode"].as_str(),
                        contract["isolation"].as_str(),
                        delivery,
                        body,
                        hash(body.as_bytes()),
                        f.now
                    ],
                )?;
                db.execute(
                    "INSERT INTO matter_run_leases VALUES(?,?,1,?,?,'active',?,?)",
                    params![run.run, run.matter, f.now, ttl_ms, f.now, run.epoch],
                )?;
                Ok(run.run.into())
            },
        )
    }
}

mod breakers;
mod projection;
mod scheduler;
pub use breakers::*;
pub use projection::*;
pub use scheduler::*;
pub mod alias_proof;
pub mod cutover;
pub mod importer;
pub mod legacy_archive;
pub mod shadow_verifier;
#[cfg(test)]
mod wave3_tests;

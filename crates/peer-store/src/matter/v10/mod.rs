//! ADR 163 Matter kernel. No public SQL handle or application callback crosses this boundary.
mod heartbeat;
mod worker_launch;
pub use heartbeat::{MaintenanceNeedDetail, WorkspaceHeartbeat};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
pub use worker_launch::WorkerLaunch;
mod attempts;
mod autonomous;
mod background;
mod bus_quiet;
pub use autonomous::*;
pub use background::*;
mod approvals;
mod children;
mod external_approvals;
mod foreground_state;
mod secondary_reads;
mod slices;
pub use foreground_state::{ForegroundSession, SettledForegroundProcess, TurnPresenceMemo};
mod direct_evidence;
mod external_exit;
mod foreground_records;
pub use external_exit::ExternalExit;
pub use foreground_records::*;
mod foreground_queue;
pub use foreground_queue::*;
mod foreground;
mod handoff;
pub use handoff::HandoffQueue;
mod gates;
pub use foreground::{ForegroundHead, FrozenRuntime};
pub use gates::{GateLease, HealedWorkerGate, StrandedGateHealReport, StrandedMainBotGate};
mod compat;
pub(in crate::matter) use compat::RawCommandError;
mod effects;
mod preparation;
mod progress;
mod repair;
pub use preparation::{DispatchPreparation, PreparedWorker, WorkerCheckpoint, WorkerPresence};
pub use repair::RepairCard;
mod waits;
pub(super) use waits::suppress_wait_notices;
pub use waits::{WaitLedger, WaitTransaction};
mod bindings;
mod continuation;
mod legacy_resource;
mod mailbox;
mod maintenance;
pub use legacy_resource::LegacyResource;
mod memory;
pub use memory::MemoryDelivery;
mod results;
mod reverify;
pub use reverify::*;
mod termination;
mod transport;
pub use termination::{HostTermination, TerminationKind};
pub use transport::{GateTransport, InputTransport, TaskTransport, TransportClaim};
#[cfg(test)]
mod tests;
mod upgrade;
mod v10_timeline;
pub use attempts::*;
pub use mailbox::*;
pub use maintenance::{MaintenanceWriter, UnknownWorktreeCandidate, WorktreeCard};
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
    UnknownOutboxKind(String),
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
fn valid_registration(bot: &str) -> bool {
    uuid::Uuid::parse_str(bot).is_ok_and(|u| u.get_version_num() == 4 && u.to_string() == bot)
}
pub(super) fn version(db: &Connection) -> Result<()> {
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
        Self::open_guarded(root, &path, guard)
    }

    /// Hold the version guard through service drain, even between connections.
    pub fn service_guard(data_home: &Path) -> Result<std::fs::File> {
        Ok(Self::open_live(data_home)?._guard)
    }

    /// Unknown external effects and parked turns are live obligations even
    /// when this process owns no active worker.
    pub fn has_unsettled_execution(&self) -> Result<bool> {
        Ok(self.db.query_row("SELECT EXISTS(SELECT 1 FROM matter_runs WHERE state!='settled') OR EXISTS(SELECT 1 FROM turn_attempts WHERE superseded_by_attempt_id IS NULL AND state NOT IN ('answered','failed','cancelled')) OR EXISTS(SELECT 1 FROM secondary_read_approvals WHERE phase!='closed') OR EXISTS(SELECT 1 FROM external_protocol_approvals WHERE phase!='closed')",[],|r|r.get(0))?)
    }
    /// Only initialize an absent live database. Existing pre-v10 stores require offline cutover.
    pub fn open_live(data_home: &Path) -> Result<Self> {
        let path = data_home.join(super::MATTER_DATABASE);
        let root = path.parent().ok_or(Error::Invalid)?;
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(root)?;
        if !std::fs::symlink_metadata(root)?.is_dir() {
            return Err(Error::Invalid);
        }
        // Local startup tasks can race the first schema commit. Serialize
        // just initialization and header admission. The cross-process
        // upgrade lock remains nonblocking and is never retried.
        static INITIALIZING: std::sync::RwLock<()> = std::sync::RwLock::new(());
        if path.try_exists()? {
            let _ready = INITIALIZING.read().map_err(|_| Error::Fenced)?;
            let admitted = super::MatterStore::new(data_home)
                .admitted_path()
                .map_err(|_| Error::Invalid)?;
            cutover::require_live_header(&admitted)?;
        } else {
            let _initializing = INITIALIZING.write().map_err(|_| Error::Fenced)?;
            if !path.try_exists()? {
                let exclusive = cutover::Cutover::acquire(root)?;
                if path.try_exists()? {
                    return Err(Error::Conflict);
                }
                cutover::clean(&path)?;
                if root.join("cutover-manifest.json").try_exists()?
                    || root.join("v9.backup").try_exists()?
                {
                    return Err(Error::Conflict);
                }
                upgrade_v9_to_v10_candidate(None, &path)?;
                exclusive.finish_initialization()?;
            }
        }
        let guard = cutover::writer_guard(root)?;
        super::MatterStore::new(data_home)
            .admitted_path()
            .map_err(|_| Error::Invalid)?;
        cutover::require_live_header(&path)?;
        let db = upgrade::connect(&path)?;
        upgrade::validate_live(&db, &path)?;
        Self::protected(root, db, guard)
    }

    fn open_guarded(root: &Path, path: &Path, guard: std::fs::File) -> Result<Self> {
        let db = upgrade::connect(path)?;
        upgrade::validate_full(&db)?;
        Self::protected(root, db, guard)
    }
    fn protected(root: &Path, db: Connection, guard: std::fs::File) -> Result<Self> {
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

    /// Return the owning `<data_home>` directory when this kernel was opened on
    /// a live `<data_home>/project-runtime/matters.sqlite` database.
    pub fn data_home(&self) -> Option<&Path> {
        (self.root.file_name() == Some(std::ffi::OsStr::new("project-runtime")))
            .then(|| self.root.parent())
            .flatten()
    }
    pub fn installed_registration(&self, workspace: &str, root: &str) -> Result<String> {
        if self.db.path().map(Path::new).and_then(Path::file_name)
            != Some(std::ffi::OsStr::new("matters.sqlite"))
            || root.is_empty()
        {
            return Err(Error::Invalid);
        }
        let mut stmt=self.db.prepare("SELECT old_key FROM legacy_map m JOIN logical_conversations l
            ON l.workspace_id=m.workspace_id AND l.bot_id=m.old_key AND l.logical_conversation_id=m.new_id
            WHERE m.workspace_id=? AND m.kind='conversation' AND m.disposition='mapped' AND m.proof_json->>'root'=? LIMIT 2")?;
        let mut rows = stmt.query(params![workspace, root])?;
        let bot: String = rows.next()?.ok_or(Error::Unknown)?.get(0)?;
        if rows.next()?.is_some() || !valid_registration(&bot) {
            return Err(Error::Conflict);
        }
        Ok(bot)
    }

    pub fn logical_workspace(&self, logical: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row(
                "SELECT workspace_id FROM logical_conversations WHERE logical_conversation_id=?",
                [logical],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn logical_for_bot(&self, workspace: &str, bot: &str) -> Result<Option<String>> {
        Ok(self.db.query_row("SELECT logical_conversation_id FROM logical_conversations WHERE workspace_id=? AND bot_id=?", params![workspace,bot],|r|r.get(0)).optional()?)
    }

    /// Host admission for a newly registered Bot. Existing workspace ownership is preserved.
    pub fn register_bot(&mut self, workspace: &str, bot: &str) -> Result<String> {
        if workspace.is_empty() || !valid_registration(bot) {
            return Err(Error::Invalid);
        }
        // Verify the complete registration in a single deferred snapshot. A miss
        // re-enters the serialized creation path and checks again under IMMEDIATE.
        {
            let snapshot = self.db.transaction()?;
            version(&snapshot)?;
            if let Some(logical) = snapshot
                .query_row(
                    "SELECT l.logical_conversation_id FROM logical_conversations l
                 JOIN workspace_writer w ON w.workspace_id=l.workspace_id
                 JOIN conversation_segments s ON s.logical_conversation_id=l.logical_conversation_id
                 WHERE l.workspace_id=? AND l.bot_id=? AND s.state='active' LIMIT 1",
                    params![workspace, bot],
                    |row| row.get(0),
                )
                .optional()?
            {
                return Ok(logical);
            }
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        version(&tx)?;
        tx.execute("INSERT OR IGNORE INTO workspace_writer(workspace_id,generation,owner,lease_until,mode) VALUES(?,1,'registration',0,'active')",[workspace])?;
        if let Some(l)=tx.query_row("SELECT logical_conversation_id FROM logical_conversations WHERE workspace_id=? AND bot_id=?",params![workspace,bot],|r|r.get(0)).optional()? {return Ok(l);}
        if !tx
            .prepare("SELECT 1 FROM workspace_writer WHERE workspace_id=? AND mode='active'")?
            .exists([workspace])?
        {
            return Err(Error::Fenced);
        }
        let l = id();
        tx.execute("INSERT INTO logical_conversations(logical_conversation_id,workspace_id,bot_id) VALUES(?,?,?)",params![l,workspace,bot])?;
        tx.execute("INSERT INTO conversation_segments(logical_conversation_id,segment_no,segment_id,manifest_ref,first_seq,state) VALUES(?,0,?,'manifest',1,'active')",params![l,id()])?;
        tx.commit()?;
        Ok(l)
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
            let mut activity = json!({"ref":receipt});
            if method == "claim_finalization"
                || (method == "claim_task_turn" && receipt == "settled")
            {
                let mut q=tx.prepare("SELECT run_id,epoch,lease_generation FROM worker_mailbox WHERE matter_id=? AND kind='settled' AND state='leased' LIMIT 2")?;
                let mut rows = q.query([m])?;
                let row = rows.next()?.ok_or(Error::Conflict)?;
                activity["runId"] = json!(row.get::<_, String>(0)?);
                activity["epoch"] = json!(row.get::<_, i64>(1)?);
                activity["leaseGeneration"] = json!(row.get::<_, i64>(2)?);
                if rows.next()?.is_some() {
                    return Err(Error::Conflict);
                }
            }
            tx.execute(
                "INSERT INTO
                  matter_activities(activity_id,matter_id,seq,kind,actor_kind,body,payload_json,operation_id,created_at,projection_kind)
                  SELECT ?,matter_id,activity_seq,?,'host','',?,?,?,? FROM matters WHERE matter_id=?",
                params![
                    id(),
                    match method {
                        "settle" | "settle_without_report" => "run_settled",
                        "reservation_cancelled" => "cancelled",
                        "reservation_failed" | "execution_unknown" => "status_changed",
                        _ => "comment",
                    },
                    activity.to_string(),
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
pub mod legacy_window;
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

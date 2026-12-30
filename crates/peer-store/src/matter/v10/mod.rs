//! ADR 163 Matter kernel. No public SQL handle or application callback crosses this boundary.
pub mod actor;
pub use actor::{
    ActorError, ActorErrorKind, ActorStats, Durability, MatterActor, MatterReadModelSnapshot,
    MatterSummary, SnapshotSlot, actor_for, evict_actor,
};
mod heartbeat;
mod worker_followup;
mod queue_control;
mod worker_launch;
mod worker_effort;
pub use worker_effort::WorkerEffortPreference;
pub use worker_followup::{
    NextTurn, OpeningBody, OpeningIssue, OpeningRecord, OpeningTransfer, OpeningUse,
    StandaloneExit, StandaloneIntent, StandaloneQuestion, StandaloneStart, StandaloneWinner,
    StartedTurn, WorkerFollowup,
};
mod worker_recovery;
mod worker_redispatch;
pub use heartbeat::{MaintenanceNeedDetail, WorkspaceHeartbeat};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
pub use worker_launch::WorkerLaunch;
pub use worker_recovery::*;
pub use worker_redispatch::{Issue as RedispatchIssue, MatterRedispatch, RedispatchReceipt};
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
mod foreground_effects;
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
mod effects;
mod preparation;
mod progress;
mod repair;
pub use preparation::{DispatchPreparation, PreparedWorker, WorkerCheckpoint, WorkerPresence};
pub use repair::RepairCard;
mod waits;
pub(super) use waits::suppress_wait_notices;
pub use waits::{WaitLedger, WaitTransaction};
mod continuation;
mod legacy_migrator;
mod mailbox;
mod maintenance;
use legacy_migrator::upgrade;
pub use legacy_migrator::{
    LegacyResource, alias_proof, cutover, importer, legacy_archive, legacy_window, shadow_verifier,
};
mod memory;
pub use memory::MemoryDelivery;
mod direct_quote;
pub use direct_quote::DirectQuote;
mod results;
mod retry_lineage;
mod reverify;
pub use reverify::*;
mod termination;
mod transport;
pub use termination::{HostTermination, TerminationKind};
pub use transport::{GateTransport, InputTransport, TaskTransport, TransportClaim};
#[cfg(test)]
mod recovery_rehearsal;
#[cfg(test)]
mod tests;
mod timeline_bytes;
mod v10_timeline;
pub use attempts::*;
pub use mailbox::*;
pub use maintenance::{MaintenanceWriter, UnknownWorktreeCandidate, WorktreeCard};
pub use results::*;
pub use upgrade::upgrade_v9_to_v10_candidate;
pub use v10_timeline::deterministic_message_id;

struct PathGate {
    open_lock: std::sync::Mutex<bool>,
    opened: std::sync::Condvar,
    active_rw: std::sync::atomic::AtomicUsize,
}

fn read_timeout() -> Error {
    Error::Sql(rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
        Some("reader_busy".into()),
    ))
}
fn remaining(deadline: std::time::Instant) -> Result<std::time::Duration> {
    deadline
        .checked_duration_since(std::time::Instant::now())
        .filter(|v| !v.is_zero())
        .ok_or_else(read_timeout)
}

// Keep the existing per-path serialized header/open sequence, but do not
// hold a mutex across SQLite. A reader shares its deadline with this wait.
struct Opening<'a>(&'a PathGate);
impl Drop for Opening<'_> {
    fn drop(&mut self) {
        *self.0.open_lock.lock().unwrap_or_else(|p| p.into_inner()) = false;
        self.0.opened.notify_all();
    }
}
impl PathGate {
    fn enter(&self, until: Option<std::time::Instant>) -> Result<Opening<'_>> {
        let mut opening = self.open_lock.lock().unwrap_or_else(|p| p.into_inner());
        while *opening {
            opening = match until {
                None => self.opened.wait(opening).unwrap_or_else(|p| p.into_inner()),
                Some(deadline) => {
                    self.opened
                        .wait_timeout(opening, remaining(deadline)?)
                        .unwrap_or_else(|p| p.into_inner())
                        .0
                }
            };
        }
        *opening = true;
        Ok(Opening(self))
    }
}

pub(super) struct ActivePathGuard(std::sync::Arc<PathGate>, Option<actor::Source>);

impl Drop for ActivePathGuard {
    fn drop(&mut self) {
        self.0
            .active_rw
            .fetch_sub(1, std::sync::atomic::Ordering::Release);
    }
}

fn canonical_db_path(path: &Path) -> Result<PathBuf> {
    Ok(path
        .parent()
        .ok_or(Error::Invalid)?
        .canonicalize()?
        .join(path.file_name().ok_or(Error::Invalid)?))
}

fn path_gate(canonical: &Path) -> std::sync::Arc<PathGate> {
    use std::sync::{Arc, Mutex, OnceLock, atomic::Ordering};
    static GATES: OnceLock<Mutex<std::collections::HashMap<PathBuf, Arc<PathGate>>>> =
        OnceLock::new();
    let mut map = GATES
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if map.len() > 64 {
        map.retain(|_, gate| {
            Arc::strong_count(gate) > 1 || gate.active_rw.load(Ordering::Acquire) > 0
        });
    }
    map.entry(canonical.to_owned())
        .or_insert_with(|| {
            Arc::new(PathGate {
                open_lock: Mutex::new(false),
                opened: Default::default(),
                active_rw: std::sync::atomic::AtomicUsize::new(0),
            })
        })
        .clone()
}

pub(super) fn acquire_live_guard(root: &Path) -> Result<std::fs::File> {
    cutover::writer_guard(root)
}

pub(super) fn require_live_header(path: &Path) -> Result<()> {
    let canonical = canonical_db_path(path)?;
    let gate = path_gate(&canonical);
    let _serial = gate.enter(None)?;
    let has_active_writer = gate.active_rw.load(std::sync::atomic::Ordering::Acquire) > 0;
    cutover::require_live_header_locked(&canonical, has_active_writer, None)
}

pub(super) fn open_live_with_header<T>(
    path: &Path,
    open: impl FnOnce(&Path) -> Result<T>,
) -> Result<(T, ActivePathGuard)> {
    open_with_deadline(path, None, None, open)
}
fn open_with_deadline<T>(
    path: &Path,
    until: Option<std::time::Instant>,
    busy_until: Option<std::time::Instant>,
    open: impl FnOnce(&Path) -> Result<T>,
) -> Result<(T, ActivePathGuard)> {
    use std::sync::atomic::Ordering;
    let canonical = canonical_db_path(path)?;
    let gate = path_gate(&canonical);
    let _serial = gate.enter(until)?;
    let has_active_writer = gate.active_rw.load(Ordering::Acquire) > 0;
    cutover::require_live_header_locked(&canonical, has_active_writer, busy_until)?;
    let value = open(&canonical)?;
    gate.active_rw.fetch_add(1, Ordering::Release);
    Ok((value, ActivePathGuard(gate.clone(), None)))
}

pub(super) fn apply_compat_schema(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    conn.execute_batch(include_str!("legacy_migrator/compat.sql"))
}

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
impl Error {
    pub fn is_busy(&self) -> bool {
        matches!(
            self,
            Self::Sql(err)
                if matches!(
                    err.sqlite_error_code(),
                    Some(
                        rusqlite::ErrorCode::DatabaseBusy
                            | rusqlite::ErrorCode::DatabaseLocked
                    )
                )
        )
    }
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
    let n: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if !matches!(n, 10 | 11) {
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
    _guard: Option<std::fs::File>,
    _active: Option<ActivePathGuard>,
}
impl MatterKernelV10 {
    /// A dedicated directory owns both the candidate and its timeline files.
    pub fn open_isolated(root: &Path) -> Result<Self> {
        let guard = acquire_live_guard(root)?;
        let path = root.join("candidate.sqlite");
        if !path.try_exists()? {
            upgrade_v9_to_v10_candidate(None, &path)?;
        }
        Self::open_guarded(root, &path, guard)
    }

    /// Hold the version guard through service drain, even between connections.
    pub fn service_guard(data_home: &Path) -> Result<std::fs::File> {
        Self::open_live(data_home)?._guard.ok_or(Error::Invalid)
    }

    /// Construct a short-lived kernel handle backed by `MatterActor`'s single-writer
    /// connection (ADR 176 §4.3). Caller MUST return the connection via `into_conn`.
    pub(super) fn from_borrowed_conn(root: PathBuf, db: Connection) -> Self {
        Self {
            db,
            root,
            _guard: None,
            _active: None,
        }
    }

    pub(super) fn into_conn(self) -> Connection {
        self.db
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
            require_live_header(&admitted)?;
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
        let guard = acquire_live_guard(root)?;
        super::MatterStore::new(data_home)
            .admitted_path()
            .map_err(|_| Error::Invalid)?;
        let (mut db, active) = open_live_with_header(&path, upgrade::connect)?;
        upgrade::validate_live(&db, &path)?;
        if super::v11::ensure_migrated(&mut db)? {
            upgrade::validate_live(&db, &path)?;
        }
        Self::protected(root, db, guard, Some(active))
    }

    fn open_guarded(root: &Path, path: &Path, guard: std::fs::File) -> Result<Self> {
        let mut db = upgrade::connect(path)?;
        upgrade::validate_full(&db)?;
        if super::v11::ensure_migrated(&mut db)? {
            upgrade::validate_full(&db)?;
        }
        Self::protected(root, db, guard, None)
    }
    fn protected(
        root: &Path,
        db: Connection,
        guard: std::fs::File,
        active: Option<ActivePathGuard>,
    ) -> Result<Self> {
        // REPLACE implicitly deletes its conflicting row. Recursive triggers cover that
        // path too. Only the separately opened erasure transaction may remove history.
        db.execute_batch(
            "PRAGMA recursive_triggers=ON;
            CREATE TEMP TRIGGER keep_result BEFORE DELETE ON main.matter_results
            BEGIN SELECT RAISE(ABORT,'immutable_result'); END;
            CREATE TEMP TRIGGER keep_run BEFORE DELETE ON main.matter_runs
            BEGIN SELECT RAISE(ABORT,'immutable_run'); END;
            CREATE TEMP TRIGGER keep_activity BEFORE DELETE ON main.matter_activities
            BEGIN SELECT RAISE(ABORT,'immutable_activity'); END;
            CREATE TEMP TRIGGER keep_worker_epoch_result BEFORE DELETE ON main.worker_epoch_results
            BEGIN SELECT RAISE(ABORT,'immutable_worker_epoch_result'); END;",
        )?;
        Ok(Self {
            db,
            root: root.to_owned(),
            _guard: Some(guard),
            _active: active,
        })
    }

    pub fn db_ref(&self) -> &Connection {
        &self.db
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

    /// Lightweight read-only handle for roster/index lookups that skips
    /// `TEMP TRIGGER` installation and write-directory creation.
    pub fn open_live_readonly(data_home: &Path) -> Result<Self> {
        let deadline = crate::ReadDeadline::after(std::time::Duration::from_secs(5));
        Self::open_readonly_until(data_home, deadline, deadline)
    }
    fn open_readonly_until(
        data_home: &Path,
        deadline: std::time::Instant,
        wait_until: std::time::Instant,
    ) -> Result<Self> {
        remaining(deadline)?;
        let path = data_home.join(super::MATTER_DATABASE);
        let root = path.parent().ok_or(Error::Invalid)?;
        if !path.try_exists()? {
            return Err(Error::Invalid);
        }
        let admitted = super::MatterStore::new(data_home)
            .admitted_path()
            .map_err(|_| Error::Invalid)?;
        let source = actor::read_source(&path)?;
        let guard = cutover::reader_guard(root)?;
        let (db, mut active) =
            open_with_deadline(&admitted, Some(deadline), Some(wait_until), |canonical| {
                remaining(deadline)?;
                let db = rusqlite::Connection::open_with_flags(
                    canonical,
                    rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                        | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW
                        | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
                )?;
                db.set_db_config(
                    rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
                    true,
                )?;
                db.busy_timeout(wait_until.saturating_duration_since(std::time::Instant::now()))?;
                db.progress_handler(256, Some(move || std::time::Instant::now() >= deadline));
                db.execute_batch(
                "PRAGMA trusted_schema=OFF; PRAGMA cache_size=-4096; PRAGMA mmap_size=268435456;",
            )?;
                Ok(db)
            })?;
        remaining(deadline)?;
        db.busy_timeout(wait_until.saturating_duration_since(std::time::Instant::now()))?;
        upgrade::validate_live(&db, &admitted)?;
        db.progress_handler(0, None::<fn() -> bool>);
        remaining(deadline)?;
        active.1 = Some(source);
        if source != actor::read_source(&path)? {
            return Err(Error::Fenced);
        }
        Ok(Self {
            db,
            root: root.to_owned(),
            _guard: Some(guard),
            _active: Some(active),
        })
    }

    pub fn has_auto_queued_main_chat_deliveries(&self, scope: &str) -> Result<bool> {
        super::v11::has_auto_queued_main_chat_deliveries(&self.db, scope)
    }

    /// Single read-only scan returning every workspace scope that currently has
    /// active/pending durable work (matters, unsettled runs, open/answered gates,
    /// non-terminal turn attempts, pending timeline outbox, open approvals,
    /// gate continuations, active orphan epochs, or stranded delivery links).
    /// Scope discovery is only a hint. The actor checks the full confirmed
    /// answer, timeline and ownership before linking any delivered report.
    pub fn scopes_with_active_obligations(&self) -> Result<std::collections::HashSet<String>> {
        let mut stmt = self.db.prepare(
            "SELECT DISTINCT scope FROM matters WHERE status IN ('pending','in_progress','waiting')
             UNION
             SELECT DISTINCT scope FROM matter_runs WHERE state != 'settled'
             UNION
             SELECT DISTINCT m.scope FROM matter_results r
               JOIN matters m ON m.scope=r.workspace_id AND m.matter_id=r.matter_id
                 AND m.active_run_id=r.run_id AND m.brief_revision=r.brief_revision
               JOIN worker_mailbox b ON b.run_id=r.run_id AND b.epoch=r.epoch AND b.matter_id=m.matter_id
               WHERE m.status='delivered' AND r.finalization_status='running'
                 AND r.timeline_delivery_status='none' AND r.execution_outcome='completed'
                 AND r.verification_status='passed' AND b.kind='settled'
                 AND b.state='cancelled' AND b.ack_at IS NULL
             UNION
             SELECT DISTINCT scope FROM decision_gates WHERE status IN ('open','answered')
             UNION
             SELECT DISTINCT l.workspace_id FROM turn_attempts ta
               JOIN logical_conversations l USING(logical_conversation_id)
               WHERE ta.superseded_by_attempt_id IS NULL
                 AND ta.state NOT IN ('answered','failed','cancelled','deferred')
             UNION
             SELECT DISTINCT l.workspace_id FROM timeline_outbox o
               JOIN logical_conversations l ON l.logical_conversation_id = o.target_logical_conversation_id
               WHERE o.state IN ('pending','committed')
             UNION
             SELECT DISTINCT workspace_id FROM secondary_read_approvals WHERE phase != 'closed'
             UNION
             SELECT DISTINCT workspace_id FROM external_protocol_approvals WHERE phase != 'closed'
             UNION
             SELECT DISTINCT l.workspace_id FROM foreground_approvals fa
               JOIN turn_attempts ta USING(attempt_id)
               JOIN logical_conversations l USING(logical_conversation_id)
               WHERE fa.phase != 'closed'
             UNION
             SELECT DISTINCT m.scope FROM gate_continuation gc
               JOIN matters m USING(matter_id)
               WHERE gc.state IN ('pending','leased','unknown')
             UNION
             SELECT DISTINCT scope FROM matter_orphan_epochs WHERE state != 'closed'",
        )?;
        let mut scopes = std::collections::HashSet::new();
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            scopes.insert(row.get::<_, String>(0)?);
        }
        if super::v11::has_v11_schema(&self.db)? {
            let mut qstmt = self.db.prepare(
                "SELECT DISTINCT scope FROM worker_deliveries WHERE delivery_status IN ('queued','claimed')
                 UNION
                 SELECT DISTINCT scope FROM worker_delivery_heads WHERE target_kind='main_chat' AND state IN ('running','stopping')",
            )?;
            let mut qrows = qstmt.query([])?;
            while let Some(row) = qrows.next()? {
                scopes.insert(row.get::<_, String>(0)?);
            }
        }
        Ok(scopes)
    }

    /// Read-only, workspace-scoped host diagnostics snapshot for `matter_diagnostics`
    /// (r45f Fix 13). Never touches credentials/vault and returns redacted structured data.
    pub fn read_diagnostics_snapshot(
        &self,
        scope: &str,
        matter_id: Option<&str>,
        limit: usize,
    ) -> Result<Value> {
        let cap = limit.clamp(1, 50) as i64;
        let mut runs = Vec::new();
        let mut worktrees = Vec::new();
        if let Some(mid) = matter_id {
            let mut stmt = self.db.prepare(
                "SELECT r.run_id, r.session_id, r.epoch, r.attempt_no, r.execution_mode,
                        r.isolation, r.delivery_contract, r.state, r.started_at, r.ended_at,
                        res.execution_outcome, res.verification_status, res.finalization_status,
                        res.finalization_summary, res.finalization_error_json,
                        rr.worktree_cleanup_state, rr.resource_json
                 FROM matter_runs r
                 LEFT JOIN matter_results res ON res.run_id = r.run_id
                 LEFT JOIN run_resources rr ON rr.run_id = r.run_id
                 WHERE r.scope = ?1 AND r.matter_id = ?2
                 ORDER BY r.epoch DESC, r.attempt_no DESC
                 LIMIT ?3",
            )?;
            let mapped = stmt.query_map(params![scope, mid, cap], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, Option<i64>>(8)?,
                    row.get::<_, Option<i64>>(9)?,
                    row.get::<_, Option<String>>(10)?,
                    row.get::<_, Option<String>>(11)?,
                    row.get::<_, Option<String>>(12)?,
                    row.get::<_, Option<String>>(13)?,
                    row.get::<_, Option<String>>(14)?,
                    row.get::<_, Option<String>>(15)?,
                    row.get::<_, Option<String>>(16)?,
                ))
            })?;
            for entry in mapped {
                let (
                    run_id,
                    session_id,
                    epoch,
                    attempt_no,
                    execution_mode,
                    isolation,
                    delivery_contract,
                    state,
                    started_at,
                    ended_at,
                    outcome,
                    verification,
                    finalization,
                    finalization_summary,
                    finalization_err,
                    cleanup_state,
                    resource_json,
                ) = entry?;
                let fin_err_val = finalization_err
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .map(super::diagnostics::redact_json_value);
                runs.push(json!({
                    "runId": run_id,
                    "sessionId": session_id,
                    "epoch": epoch,
                    "attemptNo": attempt_no,
                    "executionMode": execution_mode,
                    "isolation": isolation,
                    "deliveryContract": delivery_contract,
                    "state": state,
                    "startedAt": started_at,
                    "endedAt": ended_at,
                    "executionOutcome": outcome,
                    "verificationStatus": verification,
                    "finalizationStatus": finalization,
                    "finalizationSummary": finalization_summary
                        .as_deref()
                        .map(super::diagnostics::redact_diagnostic_text),
                    "finalizationError": fin_err_val,
                }));
                if let Some(raw_res) = resource_json
                    && let Ok(res_val) = serde_json::from_str::<Value>(&raw_res)
                {
                    let wt_path = res_val["worktreePath"]
                        .as_str()
                        .or_else(|| res_val["executionRoot"].as_str())
                        .map(str::to_owned);
                    let exists = wt_path.as_deref().is_some_and(|p| Path::new(p).exists());
                    worktrees.push(json!({
                        "runId": run_id,
                        "cleanupState": cleanup_state,
                        "branch": res_val.get("branch").cloned().unwrap_or(Value::Null),
                        "baseSha": res_val
                            .get("baselineCommit")
                            .or_else(|| res_val.get("baseSha"))
                            .cloned()
                            .unwrap_or(Value::Null),
                        "exists": exists,
                        "uncommittedCount": res_val.get("uncommittedCount").cloned().unwrap_or(Value::Null),
                        "fencedReason": res_val.get("fencedReason").cloned().unwrap_or(Value::Null),
                    }));
                }
            }
        }

        let mut control_ops = Vec::new();
        if let Some(mid) = matter_id {
            let mut stmt = self.db.prepare(
                "SELECT operation_id, principal, method, state, subject_id, updated_at_ms, receipt_json
                 FROM control_operations
                 WHERE scope = ?1 AND (subject_id = ?2 OR state IN ('pending','unknown'))
                 ORDER BY updated_at_ms DESC
                 LIMIT ?3",
            )?;
            let mapped = stmt.query_map(params![scope, mid, cap], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, Option<String>>(6)?,
                ))
            })?;
            for row in mapped {
                let (op_id, principal, method, state, subject_id, updated_at_ms, receipt_json) =
                    row?;
                let receipt_summary = receipt_json
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .map(|v| {
                        let mut out = serde_json::Map::new();
                        for k in [
                            "ok",
                            "status",
                            "code",
                            "error",
                            "errorCode",
                            "stage",
                            "reason",
                        ] {
                            if let Some(val) = v.get(k) {
                                out.insert(
                                    k.into(),
                                    super::diagnostics::redact_json_value(val.clone()),
                                );
                            }
                        }
                        Value::Object(out)
                    });
                control_ops.push(json!({
                    "operationId": op_id,
                    "principal": principal,
                    "method": method,
                    "state": state,
                    "subjectId": subject_id,
                    "updatedAtMs": updated_at_ms,
                    "hasReceipt": receipt_json.is_some(),
                    "receiptSummary": receipt_summary,
                }));
            }
        } else {
            let mut stmt = self.db.prepare(
                "SELECT operation_id, principal, method, state, subject_id, updated_at_ms, receipt_json
                 FROM control_operations
                 WHERE scope = ?1
                 ORDER BY CASE WHEN state IN ('unknown','pending') THEN 0 ELSE 1 END, updated_at_ms DESC
                 LIMIT ?2",
            )?;
            let mapped = stmt.query_map(params![scope, cap], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, Option<String>>(6)?,
                ))
            })?;
            for row in mapped {
                let (op_id, principal, method, state, subject_id, updated_at_ms, receipt_json) =
                    row?;
                control_ops.push(json!({
                    "operationId": op_id,
                    "principal": principal,
                    "method": method,
                    "state": state,
                    "subjectId": subject_id,
                    "updatedAtMs": updated_at_ms,
                    "hasReceipt": receipt_json.is_some(),
                }));
            }
        }

        let mut turn_attempts = Vec::new();
        {
            let mut stmt = self.db.prepare(
                "SELECT ta.attempt_id, ta.attempt_kind, ta.state, ta.failure_stage,
                        ta.failure_cause_code, ta.user_safe_message, ta.retryable,
                        ta.diagnostic_json, ta.created_at, ta.updated_at
                 FROM turn_attempts ta
                 JOIN logical_conversations lc USING(logical_conversation_id)
                 WHERE lc.workspace_id = ?1
                   AND ta.state IN ('failed','effect_unknown','cancelled','deferred')
                 ORDER BY ta.updated_at DESC
                 LIMIT ?2",
            )?;
            let mapped = stmt.query_map(params![scope, cap], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, i64>(8)?,
                    row.get::<_, i64>(9)?,
                ))
            })?;
            for row in mapped {
                let (
                    attempt_id,
                    kind,
                    state,
                    stage,
                    cause_code,
                    safe_msg,
                    retryable,
                    diag_json,
                    created_at,
                    updated_at,
                ) = row?;
                let diag = diag_json
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .map(super::diagnostics::redact_json_value);
                turn_attempts.push(json!({
                    "attemptId": attempt_id,
                    "attemptKind": kind,
                    "state": state,
                    "failureStage": stage,
                    "failureCauseCode": cause_code,
                    "userSafeMessage": safe_msg
                        .as_deref()
                        .map(super::diagnostics::redact_diagnostic_text),
                    "retryable": retryable != 0,
                    "diagnostic": diag,
                    "createdAt": created_at,
                    "updatedAt": updated_at,
                }));
            }
        }

        Ok(json!({
            "runs": runs,
            "worktrees": worktrees,
            "controlOperations": control_ops,
            "turnAttempts": turn_attempts,
        }))
    }

    // A pooled handle can outlive an external change to user_version. Check
    // the live format in the same transaction as the requested rows.
    fn read_versioned<T>(&self, query: impl FnOnce(&Self) -> Result<T>) -> Result<T> {
        let tx = self.db.unchecked_transaction()?;
        version(&tx)?;
        let result = query(self)?;
        tx.commit()?;
        Ok(result)
    }

    fn direct_mapping<T>(&self, query: impl FnOnce(&Self) -> Result<T>) -> Result<T> {
        let Some(source) = self._active.as_ref().and_then(|g| g.1) else {
            // A writer may already own a transaction.
            return query(self);
        };
        let path = self.root.join("matters.sqlite");
        source.verify(&path)?;
        let value = self.read_versioned(query)?;
        source.verify(&path)?;
        Ok(value)
    }
    pub fn logical_for_bot(&self, workspace: &str, bot: &str) -> Result<Option<String>> {
        self.direct_mapping(|k| k.logical_for_bot_in(workspace, bot))
    }
    fn logical_for_bot_in(&self, workspace: &str, bot: &str) -> Result<Option<String>> {
        if workspace.trim().is_empty()
            || bot.trim().is_empty()
            || workspace.contains('\0')
            || bot.contains('\0')
        {
            return Err(Error::Invalid);
        }
        let found = self.db.prepare_cached("SELECT logical_conversation_id FROM main.logical_conversations WHERE workspace_id=? AND bot_id=?")?.query_row(params![workspace,bot],|r|r.get::<_,String>(0)).optional()?;
        if found
            .as_ref()
            .is_some_and(|id| id.trim().is_empty() || id.contains('\0'))
        {
            return Err(Error::Corrupt);
        }
        Ok(found)
    }

    /// Compatibility entry point. Connection reuse only, never a process-wide
    /// roster snapshot. New directory callers request just their registered keys.
    pub fn logical_for_bots_all_cached(
        data_home: &Path,
    ) -> Result<std::sync::Arc<std::collections::HashMap<(String, String), String>>> {
        actor::all_logical(data_home)
    }

    /// Batch lookup of all `(workspace_id, bot_id) -> logical_conversation_id` mappings
    /// in a single SQLite query (eliminates N+1 lookups during `initial_roster`).
    pub fn logical_for_bots_all(
        &self,
    ) -> Result<std::collections::HashMap<(String, String), String>> {
        self.direct_mapping(Self::logical_for_bots_unchecked)
    }
    fn logical_for_bots_unchecked(
        &self,
    ) -> Result<std::collections::HashMap<(String, String), String>> {
        let mut stmt = self.db.prepare_cached(
            "SELECT workspace_id, bot_id, logical_conversation_id FROM main.logical_conversations",
        )?;
        let mut map = std::collections::HashMap::new();
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let workspace = row.get::<_, String>(0)?;
            let bot = row.get::<_, String>(1)?;
            let logical = row.get::<_, String>(2)?;
            if [&workspace, &bot, &logical]
                .iter()
                .any(|s| s.trim().is_empty() || s.contains('\0'))
                || map.insert((workspace, bot), logical).is_some()
            {
                return Err(Error::Corrupt);
            }
        }
        Ok(map)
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
        Self::write_on(&mut self.db, op, method, matter, args, apply)
    }
    fn operation_fingerprint(
        workspace: &str,
        method: &str,
        matter: Option<&str>,
        args: impl Serialize,
    ) -> Result<Vec<u8>> {
        Ok(Sha256::digest(serde_json::to_vec(&(workspace, method, matter, args))?).to_vec())
    }

    fn write_on(
        conn: &mut Connection,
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
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        f.check(&tx)?;
        let digest = Self::operation_fingerprint(f.workspace, method, matter, args)?;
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
mod projection;
mod scheduler;
pub use breakers::*;
pub use projection::*;
pub use scheduler::*;

#[cfg(test)]
mod r43_obligation_tests {
    use super::*;

    #[test]
    fn r43_scopes_with_active_obligations_matches_v10_schema_and_detects_queued_turn() {
        let dir = tempfile::tempdir().unwrap();
        let mut k = MatterKernelV10::open_live(dir.path()).unwrap();
        assert!(k.scopes_with_active_obligations().unwrap().is_empty());
        let bot = uuid::Uuid::new_v4().to_string();
        let logical = k.register_bot("ws-queued", &bot).unwrap();
        k.db.execute(
            "INSERT INTO turn_attempts(attempt_id,logical_conversation_id,attempt_kind,input_id,input_ref,idempotency_key,fingerprint,state,created_at,updated_at)
             VALUES('att-1',?,'foreground','in-1','ref-1','idem-1','fp-1','queued',1,1)",
            params![logical],
        )
        .unwrap();
        let due = k.scopes_with_active_obligations().unwrap();
        assert!(due.contains("ws-queued"), "expected ws-queued in {due:?}");
    }
}

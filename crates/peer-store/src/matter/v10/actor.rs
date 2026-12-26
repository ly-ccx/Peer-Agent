//! Dedicated single-writer WAL Actor + Write-Through in-memory read model
//! + persistent read-only connection pool for `matters.sqlite` (ADR 170 §3).
//!
//! Design invariants:
//! - Exactly one dedicated OS thread owns the persistent RW connection per
//!   canonical `matters.sqlite` file identity (`(dev, ino)` on Unix).
//! - Startup configures WAL PRAGMAs and installs the 3 immutability `TEMP
//!   TRIGGER`s once — zero per-call `open_live`, zero per-call `compat.sql`.
//! - Micro-batch group commit coalesces up to `MAX_BATCH_SIZE` (16) queued
//!   operations into a single `BEGIN IMMEDIATE ... COMMIT`, isolating per-op
//!   failures via `SAVEPOINT` so one bad op never aborts sibling requests.
//! - Tiered durability: pure `Transient` batches (heartbeats / lease renewals)
//!   commit under `PRAGMA synchronous=NORMAL`; any batch containing at least
//!   one `Strong` op (permission / settlement / Evidence / DecisionGate)
//!   promotes the entire batch to `PRAGMA synchronous=FULL` before commit.
//! - Write-Through only: `seq`, `auth_epoch`, and the immutable memory snapshot
//!   advance STRICTLY AFTER `tx.commit()` returns `Ok(())`.
//! - Cross-process safety: `PRAGMA data_version` detects external commits and
//!   invalidates the cached read-model snapshot before serving reads.

use super::{Error, MatterKernelV10, upgrade, version};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, LazyLock, Mutex, RwLock, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};
use tokio::sync::watch;

pub const MAX_BATCH_SIZE: usize = 16;
pub const RO_POOL_SIZE: usize = 3;
const WRITER_QUEUE_CAPACITY: usize = 4096;

/// Durability tier enforced on each group-commit batch (ADR 170 §3.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Durability {
    /// Heartbeats and transient lease renewals (`PRAGMA synchronous=NORMAL`).
    Transient = 0,
    /// Authority changes, settlements, gates, and Evidence (`PRAGMA synchronous=FULL`).
    Strong = 1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActorErrorKind {
    Busy,
    Locked,
    Fenced,
    Invalid,
    Schema(i64),
    Store,
    Shutdown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActorError {
    pub kind: ActorErrorKind,
    pub message: String,
}

impl ActorError {
    pub(crate) fn from_sql(err: rusqlite::Error) -> Self {
        let kind = match err.sqlite_error_code() {
            Some(rusqlite::ErrorCode::DatabaseBusy) => ActorErrorKind::Busy,
            Some(rusqlite::ErrorCode::DatabaseLocked) => ActorErrorKind::Locked,
            _ => ActorErrorKind::Store,
        };
        Self {
            kind,
            message: err.to_string(),
        }
    }

    pub(crate) fn from_kernel(err: Error) -> Self {
        match err {
            Error::Sql(sql) => Self::from_sql(sql),
            Error::Fenced => Self {
                kind: ActorErrorKind::Fenced,
                message: "workspace_fenced".into(),
            },
            Error::Version(found) => Self {
                kind: ActorErrorKind::Schema(found),
                message: format!("unsupported_schema_{found}"),
            },
            Error::Invalid => Self {
                kind: ActorErrorKind::Invalid,
                message: "invalid_request".into(),
            },
            other => Self {
                kind: ActorErrorKind::Store,
                message: format!("{other:?}"),
            },
        }
    }

    pub fn is_transient_lock(&self) -> bool {
        matches!(self.kind, ActorErrorKind::Busy | ActorErrorKind::Locked)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatterSummary {
    pub matter_id: String,
    pub scope: String,
    pub number: i64,
    pub status: String,
    pub revision: i64,
    pub active_run_id: Option<String>,
    pub changed_at: i64,
}

/// Immutable Write-Through read model snapshot swapped strictly after commit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MatterReadModelSnapshot {
    pub seq: u64,
    pub auth_epoch: u64,
    pub data_version: i64,
    pub matters: Arc<BTreeMap<String, MatterSummary>>,
    pub roster: Arc<BTreeMap<(String, String), String>>,
}

/// `#![forbid(unsafe_code)]` atomic snapshot cell with `ArcSwap`-equivalent
/// read ergonomics (~20 ns uncontended `Arc::clone` reads, zero external deps).
pub struct SnapshotSlot<T>(RwLock<Arc<T>>);

impl<T> SnapshotSlot<T> {
    pub fn new(initial: T) -> Self {
        Self(RwLock::new(Arc::new(initial)))
    }

    pub fn load(&self) -> Arc<T> {
        self.0
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn store(&self, next: Arc<T>) {
        let mut guard = self
            .0
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = next;
    }
}

#[derive(Clone, Debug, Default)]
pub struct ActorStats {
    pub batches_committed: u64,
    pub ops_committed: u64,
    pub ops_failed: u64,
    pub busy_errors: u64,
    pub locked_errors: u64,
}

struct WriteMutationResult {
    auth_changed: bool,
    updated_matters: Vec<MatterSummary>,
    updated_roster: Vec<((String, String), String)>,
}

type AnyReply = Box<dyn std::any::Any + Send>;
type WriteBox = Box<
    dyn FnOnce(
            &rusqlite::Connection,
        ) -> std::result::Result<(AnyReply, WriteMutationResult), ActorError>
        + Send,
>;

type ReplyTx = mpsc::SyncSender<std::result::Result<AnyReply, ActorError>>;

struct BorrowedWriterReply {
    conn: Connection,
    durability: Durability,
    return_tx: mpsc::SyncSender<(Connection, Durability, bool)>,
}

enum ActorCmd {
    Write {
        durability: Durability,
        op: WriteBox,
        reply: ReplyTx,
    },
    BorrowWriter {
        reply: mpsc::SyncSender<std::result::Result<BorrowedWriterReply, ActorError>>,
    },
    RefreshSnapshot {
        reply: mpsc::SyncSender<std::result::Result<(), ActorError>>,
    },
    ShrinkMemory {
        reply: mpsc::SyncSender<()>,
    },
    Shutdown,
}

struct WriterLease {
    conn: Option<Connection>,
    durability: Durability,
    dirty: bool,
    return_tx: mpsc::SyncSender<(Connection, Durability, bool)>,
}

impl Drop for WriterLease {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            let _ = self.return_tx.send((conn, self.durability, self.dirty));
        }
    }
}

const SAVEPOINT_SQL: [&str; MAX_BATCH_SIZE] = [
    "SAVEPOINT sp_0",
    "SAVEPOINT sp_1",
    "SAVEPOINT sp_2",
    "SAVEPOINT sp_3",
    "SAVEPOINT sp_4",
    "SAVEPOINT sp_5",
    "SAVEPOINT sp_6",
    "SAVEPOINT sp_7",
    "SAVEPOINT sp_8",
    "SAVEPOINT sp_9",
    "SAVEPOINT sp_10",
    "SAVEPOINT sp_11",
    "SAVEPOINT sp_12",
    "SAVEPOINT sp_13",
    "SAVEPOINT sp_14",
    "SAVEPOINT sp_15",
];

const RELEASE_SQL: [&str; MAX_BATCH_SIZE] = [
    "RELEASE SAVEPOINT sp_0",
    "RELEASE SAVEPOINT sp_1",
    "RELEASE SAVEPOINT sp_2",
    "RELEASE SAVEPOINT sp_3",
    "RELEASE SAVEPOINT sp_4",
    "RELEASE SAVEPOINT sp_5",
    "RELEASE SAVEPOINT sp_6",
    "RELEASE SAVEPOINT sp_7",
    "RELEASE SAVEPOINT sp_8",
    "RELEASE SAVEPOINT sp_9",
    "RELEASE SAVEPOINT sp_10",
    "RELEASE SAVEPOINT sp_11",
    "RELEASE SAVEPOINT sp_12",
    "RELEASE SAVEPOINT sp_13",
    "RELEASE SAVEPOINT sp_14",
    "RELEASE SAVEPOINT sp_15",
];

const ROLLBACK_SQL: [&str; MAX_BATCH_SIZE] = [
    "ROLLBACK TO SAVEPOINT sp_0; RELEASE SAVEPOINT sp_0",
    "ROLLBACK TO SAVEPOINT sp_1; RELEASE SAVEPOINT sp_1",
    "ROLLBACK TO SAVEPOINT sp_2; RELEASE SAVEPOINT sp_2",
    "ROLLBACK TO SAVEPOINT sp_3; RELEASE SAVEPOINT sp_3",
    "ROLLBACK TO SAVEPOINT sp_4; RELEASE SAVEPOINT sp_4",
    "ROLLBACK TO SAVEPOINT sp_5; RELEASE SAVEPOINT sp_5",
    "ROLLBACK TO SAVEPOINT sp_6; RELEASE SAVEPOINT sp_6",
    "ROLLBACK TO SAVEPOINT sp_7; RELEASE SAVEPOINT sp_7",
    "ROLLBACK TO SAVEPOINT sp_8; RELEASE SAVEPOINT sp_8",
    "ROLLBACK TO SAVEPOINT sp_9; RELEASE SAVEPOINT sp_9",
    "ROLLBACK TO SAVEPOINT sp_10; RELEASE SAVEPOINT sp_10",
    "ROLLBACK TO SAVEPOINT sp_11; RELEASE SAVEPOINT sp_11",
    "ROLLBACK TO SAVEPOINT sp_12; RELEASE SAVEPOINT sp_12",
    "ROLLBACK TO SAVEPOINT sp_13; RELEASE SAVEPOINT sp_13",
    "ROLLBACK TO SAVEPOINT sp_14; RELEASE SAVEPOINT sp_14",
    "ROLLBACK TO SAVEPOINT sp_15; RELEASE SAVEPOINT sp_15",
];

/// Formats a signed 64-bit integer into a stack buffer with zero heap allocation.
fn format_i64_stack(value: i64, buf: &mut [u8; 24]) -> &str {
    use std::io::Write;
    let mut cursor = std::io::Cursor::new(&mut buf[..]);
    let _ = write!(cursor, "{value}");
    let len = cursor.position() as usize;
    std::str::from_utf8(&buf[..len]).unwrap_or("0")
}

/// Bounded persistent read-only SQLite connection pool (2–4 handles).
struct RoPool {
    path: PathBuf,
    size: usize,
    conns: Mutex<VecDeque<Connection>>,
    available: Condvar,
}

impl RoPool {
    fn new(path: PathBuf, size: usize) -> std::result::Result<Self, ActorError> {
        let size = size.clamp(1, 4);
        let mut conns = VecDeque::with_capacity(size);
        for _ in 0..size {
            conns.push_back(open_readonly_conn(&path)?);
        }
        Ok(Self {
            path,
            size,
            conns: Mutex::new(conns),
            available: Condvar::new(),
        })
    }

    fn acquire(&self) -> std::result::Result<Connection, ActorError> {
        let mut guard = self
            .conns
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        loop {
            if let Some(conn) = guard.pop_front() {
                return Ok(conn);
            }
            if guard.capacity() < self.size {
                drop(guard);
                return open_readonly_conn(&self.path);
            }
            guard = self
                .available
                .wait(guard)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }

    fn release(&self, conn: Connection) {
        let mut guard = self
            .conns
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.len() < self.size {
            guard.push_back(conn);
            self.available.notify_one();
        }
    }

    fn shrink_idle(&self) {
        let mut guard = self
            .conns
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for conn in guard.iter_mut() {
            let _ = conn.execute_batch("PRAGMA shrink_memory;");
        }
    }
}

fn open_readonly_conn(path: &Path) -> std::result::Result<Connection, ActorError> {
    let resolved = path
        .parent()
        .ok_or_else(|| ActorError {
            kind: ActorErrorKind::Invalid,
            message: "missing_parent".into(),
        })?
        .canonicalize()
        .map_err(|err| ActorError {
            kind: ActorErrorKind::Store,
            message: err.to_string(),
        })?
        .join(path.file_name().ok_or_else(|| ActorError {
            kind: ActorErrorKind::Invalid,
            message: "missing_filename".into(),
        })?);
    let conn = Connection::open_with_flags(
        resolved,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NOFOLLOW
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(ActorError::from_sql)?;
    conn.busy_timeout(Duration::from_millis(5000))
        .map_err(ActorError::from_sql)?;
    conn.execute_batch(
        "PRAGMA cache_size=-8192;
         PRAGMA temp_store=MEMORY;
         PRAGMA trusted_schema=OFF;",
    )
    .map_err(ActorError::from_sql)?;
    super::apply_compat_schema(&conn).map_err(ActorError::from_sql)?;
    Ok(conn)
}

fn open_writer_conn(
    data_home: &Path,
    path: &Path,
) -> std::result::Result<(Connection, std::fs::File), ActorError> {
    // Run existing live header/schema admission once at actor startup.
    let kernel = MatterKernelV10::open_live(data_home).map_err(ActorError::from_kernel)?;
    let guard = super::acquire_live_guard(path.parent().ok_or_else(|| ActorError {
        kind: ActorErrorKind::Invalid,
        message: "missing_parent".into(),
    })?)
    .map_err(ActorError::from_kernel)?;
    drop(kernel);
    let conn = upgrade::connect(path).map_err(ActorError::from_kernel)?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA busy_timeout=5000;
         PRAGMA cache_size=-32768;
         PRAGMA temp_store=MEMORY;
         PRAGMA foreign_keys=ON;
         PRAGMA trusted_schema=OFF;
         PRAGMA recursive_triggers=ON;
         PRAGMA synchronous=NORMAL;
         CREATE TEMP TRIGGER IF NOT EXISTS keep_result BEFORE DELETE ON main.matter_results
         BEGIN SELECT RAISE(ABORT,'immutable_result'); END;
         CREATE TEMP TRIGGER IF NOT EXISTS keep_run BEFORE DELETE ON main.matter_runs
         BEGIN SELECT RAISE(ABORT,'immutable_run'); END;
         CREATE TEMP TRIGGER IF NOT EXISTS keep_activity BEFORE DELETE ON main.matter_activities
         BEGIN SELECT RAISE(ABORT,'immutable_activity'); END;
         CREATE TEMP TRIGGER IF NOT EXISTS keep_worker_epoch_result BEFORE DELETE ON main.worker_epoch_results
         BEGIN SELECT RAISE(ABORT,'immutable_worker_epoch_result'); END;",
    )
    .map_err(ActorError::from_sql)?;
    super::apply_compat_schema(&conn).map_err(ActorError::from_sql)?;
    Ok((conn, guard))
}

fn load_snapshot_from_conn(
    conn: &Connection,
    seq: u64,
    auth_epoch: u64,
) -> std::result::Result<MatterReadModelSnapshot, ActorError> {
    let data_version: i64 = conn
        .prepare_cached("PRAGMA data_version")
        .map_err(ActorError::from_sql)?
        .query_row([], |r| r.get(0))
        .map_err(ActorError::from_sql)?;
    let mut matters = BTreeMap::new();
    {
        let mut stmt = conn
            .prepare_cached(
                "SELECT matter_id, scope, number, status, revision, active_run_id, changed_at
                 FROM matters",
            )
            .map_err(ActorError::from_sql)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(MatterSummary {
                    matter_id: r.get(0)?,
                    scope: r.get(1)?,
                    number: r.get(2)?,
                    status: r.get(3)?,
                    revision: r.get(4)?,
                    active_run_id: r.get(5)?,
                    changed_at: r.get(6)?,
                })
            })
            .map_err(ActorError::from_sql)?;
        for row in rows {
            let summary = row.map_err(ActorError::from_sql)?;
            matters.insert(summary.matter_id.clone(), summary);
        }
    }
    let mut roster = BTreeMap::new();
    {
        let mut stmt = conn
            .prepare_cached(
                "SELECT workspace_id, bot_id, logical_conversation_id FROM logical_conversations",
            )
            .map_err(ActorError::from_sql)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    (r.get::<_, String>(0)?, r.get::<_, String>(1)?),
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(ActorError::from_sql)?;
        for row in rows {
            let (key, val) = row.map_err(ActorError::from_sql)?;
            roster.insert(key, val);
        }
    }
    Ok(MatterReadModelSnapshot {
        seq,
        auth_epoch,
        data_version,
        matters: Arc::new(matters),
        roster: Arc::new(roster),
    })
}

/// Process-local handle to the single-writer WAL actor for one `data_home`.
pub struct MatterActor {
    db_path: PathBuf,
    tx: mpsc::SyncSender<ActorCmd>,
    snapshot: Arc<SnapshotSlot<MatterReadModelSnapshot>>,
    auth_epoch_tx: watch::Sender<u64>,
    ro_pool: RoPool,
    stats: Arc<Mutex<ActorStats>>,
    seq: Arc<AtomicU64>,
    closed: AtomicBool,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl MatterActor {
    pub fn open(data_home: &Path) -> std::result::Result<Arc<Self>, ActorError> {
        let db_path = data_home.join(super::super::MATTER_DATABASE);
        let (conn, guard) = open_writer_conn(data_home, &db_path)?;
        let initial = load_snapshot_from_conn(&conn, 0, 0)?;
        let ro_pool = RoPool::new(db_path.clone(), RO_POOL_SIZE)?;
        let snapshot = Arc::new(SnapshotSlot::new(initial));
        let (auth_epoch_tx, _) = watch::channel(0u64);
        let stats = Arc::new(Mutex::new(ActorStats::default()));
        let seq = Arc::new(AtomicU64::new(0));
        let (tx, rx) = mpsc::sync_channel::<ActorCmd>(WRITER_QUEUE_CAPACITY);

        let thread_snapshot = Arc::clone(&snapshot);
        let thread_epoch_tx = auth_epoch_tx.clone();
        let thread_stats = Arc::clone(&stats);
        let thread_seq = Arc::clone(&seq);

        let thread = std::thread::Builder::new()
            .name("peer-sqlite-actor".into())
            .spawn(move || {
                // Hold the shared cutover lock even while lending the writer.
                let _version_guard = guard;
                run_writer_loop(
                    conn,
                    rx,
                    thread_snapshot,
                    thread_epoch_tx,
                    thread_stats,
                    thread_seq,
                );
            })
            .map_err(|err| ActorError {
                kind: ActorErrorKind::Store,
                message: err.to_string(),
            })?;

        Ok(Arc::new(Self {
            db_path,
            tx,
            snapshot,
            auth_epoch_tx,
            ro_pool,
            stats,
            seq,
            closed: AtomicBool::new(false),
            thread: Mutex::new(Some(thread)),
        }))
    }

    pub fn snapshot(&self) -> Arc<MatterReadModelSnapshot> {
        self.snapshot.load()
    }

    /// Reads the Write-Through snapshot after verifying cross-process
    /// `PRAGMA data_version` on a persistent RO connection.
    pub fn snapshot_checked(
        &self,
    ) -> std::result::Result<Arc<MatterReadModelSnapshot>, ActorError> {
        let cached = self.snapshot.load();
        let ro = self.ro_pool.acquire()?;
        let dv_res = ro
            .prepare_cached("PRAGMA data_version")
            .and_then(|mut s| s.query_row([], |r| r.get::<_, i64>(0)));
        self.ro_pool.release(ro);
        let dv = dv_res.map_err(ActorError::from_sql)?;
        if dv == cached.data_version {
            return Ok(cached);
        }
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.tx
            .send(ActorCmd::RefreshSnapshot { reply: reply_tx })
            .map_err(|_| ActorError {
                kind: ActorErrorKind::Shutdown,
                message: "actor_shutdown".into(),
            })?;
        reply_rx.recv().map_err(|_| ActorError {
            kind: ActorErrorKind::Shutdown,
            message: "actor_reply_dropped".into(),
        })??;
        Ok(self.snapshot.load())
    }

    pub fn subscribe_auth_epoch(&self) -> watch::Receiver<u64> {
        self.auth_epoch_tx.subscribe()
    }

    pub fn stats(&self) -> ActorStats {
        self.stats
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn current_seq(&self) -> u64 {
        self.seq.load(Ordering::Acquire)
    }

    /// Execute a read-only query on the persistent RO connection pool.
    pub fn read<T>(
        &self,
        f: impl FnOnce(&Connection) -> std::result::Result<T, ActorError>,
    ) -> std::result::Result<T, ActorError> {
        let conn = self.ro_pool.acquire()?;
        let res = f(&conn);
        self.ro_pool.release(conn);
        res
    }

    /// Execute a read-only query using the pre-installed `compat.sql` temp views
    /// on a persistent RO connection (zero `open_live`, zero `compat.sql` rebuild).
    pub fn read_compat<T>(
        &self,
        bot: Option<&str>,
        f: impl FnOnce(&Connection) -> std::result::Result<T, ActorError>,
    ) -> std::result::Result<T, ActorError> {
        let conn = self.ro_pool.acquire()?;
        let setup = (|| -> std::result::Result<(), ActorError> {
            conn.prepare_cached("DELETE FROM caller")
                .and_then(|mut s| s.execute([]))
                .map_err(ActorError::from_sql)?;
            if let Some(b) = bot {
                conn.prepare_cached("INSERT INTO caller VALUES(?1)")
                    .and_then(|mut s| s.execute([b]))
                    .map_err(ActorError::from_sql)?;
            }
            Ok(())
        })();
        let res = match setup {
            Ok(()) => f(&conn),
            Err(err) => Err(err),
        };
        self.ro_pool.release(conn);
        res
    }

    /// Fast Write-Through lookup of `logical_conversation_id` (cross-process
    /// safe via `PRAGMA data_version`, zero `open_live`).
    pub fn read_logical_for_bot(
        &self,
        workspace_id: &str,
        bot_id: &str,
    ) -> std::result::Result<Option<String>, ActorError> {
        let snap = self.snapshot_checked()?;
        Ok(snap
            .roster
            .get(&(workspace_id.to_owned(), bot_id.to_owned()))
            .cloned())
    }

    /// Fast Write-Through list of Matter summaries for a workspace.
    pub fn list_matters_fast(
        &self,
        scope: &str,
    ) -> std::result::Result<Vec<MatterSummary>, ActorError> {
        let snap = self.snapshot_checked()?;
        Ok(snap
            .matters
            .values()
            .filter(|m| m.scope == scope)
            .cloned()
            .collect())
    }

    /// Fast Write-Through single Matter summary lookup.
    pub fn get_matter_summary(
        &self,
        scope: &str,
        matter_id: &str,
    ) -> std::result::Result<Option<MatterSummary>, ActorError> {
        let snap = self.snapshot_checked()?;
        Ok(snap
            .matters
            .get(matter_id)
            .filter(|m| m.scope == scope)
            .cloned())
    }

    /// Refresh the Write-Through snapshot after a commit executed outside the
    /// actor writer thread.
    pub fn refresh_snapshot(&self) -> std::result::Result<(), ActorError> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.tx
            .send(ActorCmd::RefreshSnapshot { reply: reply_tx })
            .map_err(|_| ActorError {
                kind: ActorErrorKind::Shutdown,
                message: "actor_shutdown".into(),
            })?;
        reply_rx.recv().map_err(|_| ActorError {
            kind: ActorErrorKind::Shutdown,
            message: "actor_reply_dropped".into(),
        })??;
        Ok(())
    }

    /// Borrow the actor's persistent RW connection (with `compat.sql` and
    /// immutability temp triggers already installed) on the caller's stack so
    /// non-`'static` closures run with zero `open_live`, zero `compat.sql`
    /// rebuild, and zero cross-connection SQLite lock contention.
    pub fn with_writer<T>(
        &self,
        bot: Option<&str>,
        f: impl FnOnce(&mut Connection) -> std::result::Result<(T, bool), ActorError>,
    ) -> std::result::Result<T, ActorError> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.tx
            .send(ActorCmd::BorrowWriter { reply: reply_tx })
            .map_err(|_| ActorError {
                kind: ActorErrorKind::Shutdown,
                message: "actor_shutdown".into(),
            })?;
        let borrowed = reply_rx.recv().map_err(|_| ActorError {
            kind: ActorErrorKind::Shutdown,
            message: "actor_reply_dropped".into(),
        })??;
        let mut lease = WriterLease {
            conn: Some(borrowed.conn),
            durability: borrowed.durability,
            dirty: false,
            return_tx: borrowed.return_tx,
        };
        let conn = lease.conn.as_mut().expect("writer leased");
        conn.prepare_cached("DELETE FROM caller")
            .and_then(|mut s| s.execute([]))
            .map_err(ActorError::from_sql)?;
        if let Some(b) = bot {
            conn.prepare_cached("INSERT INTO caller VALUES(?1)")
                .and_then(|mut s| s.execute([b]))
                .map_err(ActorError::from_sql)?;
        }
        let (value, dirty) = f(conn)?;
        lease.dirty = dirty;
        Ok(value)
    }

    /// Execute a `MatterKernelV10` closure directly on the actor's single-writer
    /// WAL connection without calling `open_live` or contending with other
    /// writers (ADR 176 §4.3). Never hold across `.await`.
    pub fn with_kernel<T>(
        &self,
        dirty_on_ok: bool,
        f: impl FnOnce(&mut MatterKernelV10) -> super::Result<T>,
    ) -> super::Result<T> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.tx
            .send(ActorCmd::BorrowWriter { reply: reply_tx })
            .map_err(|_| Error::Fenced)?;
        let borrowed =
            reply_rx
                .recv()
                .map_err(|_| Error::Fenced)?
                .map_err(|err| match err.kind {
                    ActorErrorKind::Busy => Error::Sql(rusqlite::Error::SqliteFailure(
                        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
                        Some(err.message),
                    )),
                    ActorErrorKind::Locked => Error::Sql(rusqlite::Error::SqliteFailure(
                        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_LOCKED),
                        Some(err.message),
                    )),
                    ActorErrorKind::Fenced => Error::Fenced,
                    ActorErrorKind::Invalid => Error::Invalid,
                    ActorErrorKind::Schema(v) => Error::Version(v),
                    ActorErrorKind::Store | ActorErrorKind::Shutdown => Error::Unknown,
                })?;
        struct BorrowedKernel {
            kernel: Option<MatterKernelV10>,
            durability: Durability,
            dirty: bool,
            return_tx: mpsc::SyncSender<(Connection, Durability, bool)>,
        }
        impl Drop for BorrowedKernel {
            fn drop(&mut self) {
                if let Some(kernel) = self.kernel.take() {
                    let _ = self
                        .return_tx
                        .send((kernel.into_conn(), self.durability, self.dirty));
                }
            }
        }
        let root = self
            .db_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let mut lease = BorrowedKernel {
            kernel: Some(MatterKernelV10::from_borrowed_conn(root, borrowed.conn)),
            durability: borrowed.durability,
            dirty: false,
            return_tx: borrowed.return_tx,
        };
        let res = f(lease.kernel.as_mut().expect("borrowed kernel"));
        if res.is_ok() && dirty_on_ok {
            lease.dirty = true;
        }
        res
    }

    /// Release idle SQLite page cache memory on both the writer connection and
    /// all currently idle connections in the RO pool.
    pub fn shrink_memory(&self) {
        self.ro_pool.shrink_idle();
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        if self
            .tx
            .send(ActorCmd::ShrinkMemory { reply: reply_tx })
            .is_ok()
        {
            let _ = reply_rx.recv();
        }
    }

    /// Submit a write closure to the single-writer group-commit loop.
    pub fn write<T: Send + 'static>(
        &self,
        durability: Durability,
        f: impl FnOnce(&Connection) -> std::result::Result<(T, bool), ActorError> + Send + 'static,
    ) -> std::result::Result<T, ActorError> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let op: WriteBox = Box::new(move |conn| {
            let (value, auth_changed) = f(conn)?;
            Ok((
                Box::new(value) as AnyReply,
                WriteMutationResult {
                    auth_changed,
                    updated_matters: Vec::new(),
                    updated_roster: Vec::new(),
                },
            ))
        });
        self.tx
            .send(ActorCmd::Write {
                durability,
                op,
                reply: reply_tx,
            })
            .map_err(|_| ActorError {
                kind: ActorErrorKind::Shutdown,
                message: "actor_shutdown".into(),
            })?;
        let boxed = reply_rx.recv().map_err(|_| ActorError {
            kind: ActorErrorKind::Shutdown,
            message: "actor_reply_dropped".into(),
        })??;
        let value = *boxed.downcast::<T>().map_err(|_| ActorError {
            kind: ActorErrorKind::Store,
            message: "writer_reply_type_mismatch".into(),
        })?;
        Ok(value)
    }

    /// ADR 175 single-writer delivery & queue transactions.
    pub fn sync_delivery_head(
        &self,
        cmd: crate::matter::v11::SyncHeadCmd,
    ) -> std::result::Result<crate::matter::v11::WorkerDeliveryHead, ActorError> {
        self.write(Durability::Strong, move |conn| {
            let head = crate::matter::v11::sync_delivery_head(conn, &cmd)
                .map_err(ActorError::from_kernel)?;
            Ok((head, false))
        })
    }

    pub fn enqueue_or_resume_delivery(
        &self,
        cmd: crate::matter::v11::EnqueueDeliveryCmd,
    ) -> std::result::Result<crate::matter::v11::EnqueueDeliveryOutcome, ActorError> {
        self.write(Durability::Strong, move |conn| {
            let out = crate::matter::v11::enqueue_or_resume_delivery(conn, &cmd)
                .map_err(ActorError::from_kernel)?;
            if matches!(
                out,
                crate::matter::v11::EnqueueDeliveryOutcome::QueuedForNextTurn { .. }
                    | crate::matter::v11::EnqueueDeliveryOutcome::QueuedTurnBoundary { .. }
                    | crate::matter::v11::EnqueueDeliveryOutcome::SteerLiveTicket { .. }
                    | crate::matter::v11::EnqueueDeliveryOutcome::ResumedInPlaceClaimed { .. }
            ) {
                crate::matter::v11::bump_slot_revision(
                    conn,
                    &cmd.scope,
                    cmd.target_kind,
                    &cmd.target_id,
                    cmd.now_ms,
                )
                .map_err(ActorError::from_kernel)?;
            }
            Ok((out, false))
        })
    }

    pub fn enqueue_main_chat_if_active(
        &self,
        cmd: crate::matter::v11::EnqueueDeliveryCmd,
        logical_conversation_id: Option<String>,
        hint_active_in_memory: bool,
    ) -> std::result::Result<Option<crate::matter::v11::EnqueueDeliveryOutcome>, ActorError> {
        self.write(Durability::Strong, move |conn| {
            let out = crate::matter::v11::enqueue_main_chat_if_active(
                conn,
                &cmd,
                logical_conversation_id.as_deref(),
                hint_active_in_memory,
            )
            .map_err(ActorError::from_kernel)?;
            Ok((out, false))
        })
    }

    /// worker.delivery.send has no separate direct-submission step. Publish
    /// the claim and its preparing slot together or return the queued receipt.
    pub fn admit_main_chat_delivery(
        &self,
        cmd: crate::matter::v11::EnqueueDeliveryCmd,
        active: bool,
    ) -> std::result::Result<crate::matter::v11::EnqueueDeliveryOutcome, ActorError> {
        self.write(Durability::Strong, move |db| {
            let outcome = crate::matter::v11::admit_main_chat_delivery(db, &cmd, active)
                .map_err(ActorError::from_kernel)?;
            Ok((outcome, false))
        })
    }

    pub fn has_active_foreground_attempt(
        &self,
        workspace_id: &str,
        logical_conversation_id: Option<&str>,
    ) -> std::result::Result<bool, ActorError> {
        let conn = self.ro_pool.acquire()?;
        let res = crate::matter::v11::has_active_foreground_attempt(
            &conn,
            workspace_id,
            logical_conversation_id,
        )
        .map_err(ActorError::from_kernel);
        self.ro_pool.release(conn);
        res
    }

    pub fn try_settle_or_continue(
        &self,
        cmd: crate::matter::v11::SettleOrContinueCmd,
    ) -> std::result::Result<crate::matter::v11::SettleOrContinueOutcome, ActorError> {
        self.write(Durability::Strong, move |conn| {
            let out = crate::matter::v11::try_settle_or_continue(conn, &cmd)
                .map_err(ActorError::from_kernel)?;
            Ok((out, false))
        })
    }

    pub fn apply_queue_action(
        &self,
        cmd: crate::matter::v11::QueueActionCmd,
    ) -> std::result::Result<crate::matter::v11::QueueActionOutcome, ActorError> {
        self.write(Durability::Strong, move |conn| {
            let out = crate::matter::v11::apply_queue_action(conn, &cmd)
                .map_err(ActorError::from_kernel)?;
            Ok((out, false))
        })
    }

    pub fn settle_steer(
        &self,
        ticket: crate::matter::v11::WorkerDeliveryRow,
        turn: Option<String>,
        receipt: crate::matter::v11::SteerReceipt,
        now: i64,
    ) -> std::result::Result<(), ActorError> {
        self.write(Durability::Strong, move |conn| {
            crate::matter::v11::settle_steer(conn, &ticket, turn.as_deref(), receipt, now)
                .map_err(ActorError::from_kernel)?;
            Ok(((), false))
        })
    }

    pub fn boundary_handoff(
        &self,
        row: crate::matter::v11::WorkerDeliveryRow,
        receipt: Option<String>,
        now: i64,
    ) -> std::result::Result<crate::matter::v11::WorkerDeliveryRow, ActorError> {
        self.write(Durability::Strong, move |db| {
            let row = crate::matter::v11::boundary_handoff(db, &row, receipt.as_deref(), now)
                .map_err(ActorError::from_kernel)?;
            Ok((row, false))
        })
    }

    #[cfg(test)]
    pub fn mark_deliveries_delivered(
        &self,
        delivery_ids: Vec<String>,
        mode: crate::matter::v11::DeliveryMode,
        acked_turn_id: Option<String>,
        now_ms: i64,
    ) -> std::result::Result<usize, ActorError> {
        self.write(Durability::Strong, move |conn| {
            let n = crate::matter::v11::mark_deliveries_delivered(
                conn,
                &delivery_ids,
                mode,
                acked_turn_id.as_deref(),
                now_ms,
            )
            .map_err(ActorError::from_kernel)?;
            Ok((n, false))
        })
    }

    pub fn reclaim_expired_deliveries(
        &self,
        now_ms: i64,
    ) -> std::result::Result<Vec<crate::matter::v11::WorkerDeliveryRow>, ActorError> {
        self.write(Durability::Strong, move |conn| {
            let rows = crate::matter::v11::reclaim_expired_claimed_deliveries(conn, now_ms)
                .map_err(ActorError::from_kernel)?;
            Ok((rows, false))
        })
    }

    pub fn record_worker_epoch_result(
        &self,
        row: crate::matter::v11::WorkerEpochResultRow,
    ) -> std::result::Result<crate::matter::v11::WorkerEpochResultRow, ActorError> {
        self.write(Durability::Strong, move |conn| {
            let saved = crate::matter::v11::insert_worker_epoch_result(conn, &row)
                .map_err(ActorError::from_kernel)?;
            Ok((saved, false))
        })
    }

    pub fn mark_epoch_result_parent_notified(
        &self,
        result_id: String,
    ) -> std::result::Result<bool, ActorError> {
        self.write(Durability::Strong, move |conn| {
            let ok = crate::matter::v11::mark_epoch_result_parent_notified(conn, &result_id)
                .map_err(ActorError::from_kernel)?;
            Ok((ok, false))
        })
    }

    pub fn list_queued_deliveries(
        &self,
        scope: &str,
        target_kind: crate::matter::v11::DeliveryTargetKind,
        target_id: &str,
    ) -> std::result::Result<
        (
            Option<crate::matter::v11::WorkerDeliveryHead>,
            Vec<crate::matter::v11::WorkerDeliveryRow>,
        ),
        ActorError,
    > {
        let conn = self.ro_pool.acquire()?;
        let res = (|| {
            let head = crate::matter::v11::get_delivery_head(&conn, scope, target_kind, target_id)
                .map_err(ActorError::from_kernel)?;
            let items =
                crate::matter::v11::list_queued_deliveries(&conn, scope, target_kind, target_id)
                    .map_err(ActorError::from_kernel)?;
            Ok((head, items))
        })();
        self.ro_pool.release(conn);
        res
    }

    pub fn get_delivery_head(
        &self,
        scope: &str,
        target_kind: crate::matter::v11::DeliveryTargetKind,
        target_id: &str,
    ) -> std::result::Result<Option<crate::matter::v11::WorkerDeliveryHead>, ActorError> {
        let conn = self.ro_pool.acquire()?;
        let res = crate::matter::v11::get_delivery_head(&conn, scope, target_kind, target_id)
            .map_err(ActorError::from_kernel);
        self.ro_pool.release(conn);
        res
    }

    /// ADR 176 lock-free CQRS read of the unified execution slot, queue, and
    /// orthogonal background coordination summary.
    pub fn read_projected_slot_snapshot(
        &self,
        scope: &str,
        target_kind: crate::matter::v11::DeliveryTargetKind,
        target_id: &str,
    ) -> std::result::Result<crate::matter::v11::ProjectedSlotSnapshot, ActorError> {
        let conn = self.ro_pool.acquire()?;
        let res = conn
            .unchecked_transaction()
            .map_err(ActorError::from_sql)
            .and_then(|tx| {
                crate::matter::v11::read_projected_slot_snapshot(&tx, scope, target_kind, target_id)
                    .map_err(ActorError::from_kernel)
            });
        self.ro_pool.release(conn);
        res
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_slot_phase(
        &self,
        scope: String,
        target_kind: crate::matter::v11::DeliveryTargetKind,
        target_id: String,
        phase: crate::matter::v11::ExecutionSlotPhase,
        active_turn_id: Option<String>,
        has_visible_text: Option<bool>,
        drain_policy: Option<crate::matter::v11::QueueDrainPolicy>,
        pause_reason: Option<Option<String>>,
        owner_epoch: Option<String>,
        engine_kind: crate::matter::v11::DeliveryEngineKind,
        supports_mid_turn_steer: bool,
        now_ms: i64,
    ) -> std::result::Result<crate::matter::v11::WorkerSchedulerSlot, ActorError> {
        self.write(Durability::Strong, move |conn| {
            let pause_ref = pause_reason.as_ref().map(|o| o.as_deref());
            let slot = crate::matter::v11::set_slot_phase(
                conn,
                &scope,
                target_kind,
                &target_id,
                phase,
                active_turn_id.as_deref(),
                has_visible_text,
                drain_policy,
                pause_ref,
                owner_epoch.as_deref(),
                engine_kind,
                supports_mid_turn_steer,
                now_ms,
            )
            .map_err(ActorError::from_kernel)?;
            Ok((slot, false))
        })
    }

    pub fn mark_slot_visible_text(
        &self,
        scope: String,
        target_kind: crate::matter::v11::DeliveryTargetKind,
        target_id: String,
        turn_id: Option<String>,
        now_ms: i64,
    ) -> std::result::Result<Option<crate::matter::v11::WorkerSchedulerSlot>, ActorError> {
        self.write(Durability::Transient, move |conn| {
            let slot = crate::matter::v11::mark_slot_visible_text(
                conn,
                &scope,
                target_kind,
                &target_id,
                turn_id.as_deref(),
                now_ms,
            )
            .map_err(ActorError::from_kernel)?;
            Ok((slot, false))
        })
    }

    pub fn finalize_and_advance(
        &self,
        cmd: crate::matter::v11::FinalizeAndAdvanceCmd,
    ) -> std::result::Result<crate::matter::v11::FinalizeAndAdvanceOutcome, ActorError> {
        self.write(Durability::Strong, move |conn| {
            let out = crate::matter::v11::finalize_and_advance(conn, &cmd)
                .map_err(ActorError::from_kernel)?;
            Ok((out, false))
        })
    }

    pub fn reconcile_startup_slots(
        &self,
        scope_filter: Option<String>,
        current_owner_epoch: String,
        now_ms: i64,
    ) -> std::result::Result<Vec<crate::matter::v11::StartupReconcileTarget>, ActorError> {
        self.write(Durability::Strong, move |conn| {
            let targets = crate::matter::v11::reconcile_startup_slots(
                conn,
                scope_filter.as_deref(),
                &current_owner_epoch,
                now_ms,
            )
            .map_err(ActorError::from_kernel)?;
            Ok((targets, false))
        })
    }

    /// Submit a raw lease heartbeat update directly against normalized tables
    /// (`authorized_run_slots`, `matter_runs`, `matter_run_leases`, `matters`)
    /// with `Durability::Transient`, zero `open_live`, and zero `compat.sql`.
    pub fn heartbeat_run_lease(
        &self,
        scope: &str,
        run_id: &str,
        token: i64,
        now_ms: i64,
        owner: &str,
        generation: i64,
    ) -> std::result::Result<i64, ActorError> {
        let scope = scope.to_owned();
        let run_id = run_id.to_owned();
        let owner = owner.to_owned();
        let fence_now_ms = chrono::Utc::now().timestamp_millis();
        self.write(Durability::Transient, move |conn| {
            version(conn).map_err(ActorError::from_kernel)?;
            crate::matter::erasure::check_pending(conn).map_err(|err| match err {
                crate::matter::MatterStoreError::Busy => ActorError {
                    kind: ActorErrorKind::Busy,
                    message: "erasure_busy".into(),
                },
                _ => ActorError {
                    kind: ActorErrorKind::Fenced,
                    message: "erasure_pending".into(),
                },
            })?;
            let fenced_ok: bool = conn
                .prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM workspace_writer
                     WHERE workspace_id=?1 AND owner=?2 AND generation=?3
                       AND mode='active' AND lease_until>?4)",
                )
                .map_err(ActorError::from_sql)?
                .query_row(params![scope, owner, generation, fence_now_ms], |r| {
                    r.get(0)
                })
                .map_err(ActorError::from_sql)?;
            if !fenced_ok {
                return Err(ActorError {
                    kind: ActorErrorKind::Fenced,
                    message: "writer_fenced".into(),
                });
            }
            let active: Option<String> = conn
                .prepare_cached(
                    "SELECT r.run_id FROM authorized_run_slots r
                     WHERE r.scope=?1 AND (r.session_id=?2 OR r.run_id=?2)",
                )
                .map_err(ActorError::from_sql)?
                .query_row(params![scope, run_id], |r| r.get(0))
                .optional()
                .map_err(ActorError::from_sql)?;
            let target_run = active.as_deref().unwrap_or(&run_id);
            let lease_row: Option<(String, i64, i64, i64, String)> = conn
                .prepare_cached(
                    "SELECT matter_id, fencing_token, heartbeat_at_ms, ttl_ms, state
                     FROM matter_run_leases WHERE run_id=?1",
                )
                .map_err(ActorError::from_sql)?
                .query_row([target_run], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })
                .optional()
                .map_err(ActorError::from_sql)?;
            let Some((matter_id, fencing_token, heartbeat_at_ms, ttl_ms, state)) = lease_row else {
                return Err(ActorError {
                    kind: ActorErrorKind::Invalid,
                    message: "lease_not_found".into(),
                });
            };
            if active.is_none() {
                let exists_run: bool = conn
                    .prepare_cached(
                        "SELECT EXISTS(SELECT 1 FROM matter_runs
                         WHERE scope=?1 AND (run_id=?2 OR session_id=?2))",
                    )
                    .map_err(ActorError::from_sql)?
                    .query_row(params![scope, run_id], |r| r.get(0))
                    .map_err(ActorError::from_sql)?;
                if exists_run {
                    return Err(ActorError {
                        kind: ActorErrorKind::Fenced,
                        message: "run_not_authorized".into(),
                    });
                }
            }
            if fencing_token != token
                || state != "active"
                || heartbeat_at_ms.saturating_add(ttl_ms) <= now_ms
            {
                return Err(ActorError {
                    kind: ActorErrorKind::Fenced,
                    message: "lease_token_or_ttl_invalid".into(),
                });
            }
            let matter_exists: bool = conn
                .prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM matters WHERE scope=?1 AND matter_id=?2)",
                )
                .map_err(ActorError::from_sql)?
                .query_row(params![scope, matter_id], |r| r.get(0))
                .map_err(ActorError::from_sql)?;
            if !matter_exists {
                return Err(ActorError {
                    kind: ActorErrorKind::Invalid,
                    message: "matter_not_found".into(),
                });
            }
            let mut ts_buf = [0u8; 24];
            let now_str = format_i64_stack(now_ms, &mut ts_buf);
            conn.prepare_cached(
                "UPDATE matter_run_leases SET heartbeat_at_ms=?1, updated_at=?2 WHERE run_id=?3",
            )
            .map_err(ActorError::from_sql)?
            .execute(params![now_ms, now_str, target_run])
            .map_err(ActorError::from_sql)?;
            conn.prepare_cached(
                "UPDATE workspace_writer SET projection_seq=projection_seq+1
                 WHERE workspace_id=?1 AND owner=?2 AND generation=?3
                   AND mode='active' AND lease_until>?4",
            )
            .map_err(ActorError::from_sql)?
            .execute(params![scope, owner, generation, fence_now_ms])
            .map_err(ActorError::from_sql)?;
            Ok((now_ms, false))
        })
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub fn shutdown(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        let _ = self.tx.send(ActorCmd::Shutdown);
        if let Some(handle) = self
            .thread
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            let _ = handle.join();
        }
    }
}

impl Drop for MatterActor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[allow(clippy::too_many_arguments)]
fn execute_commit_batch(
    conn: &mut Connection,
    current_durability: &mut Durability,
    batch_durability: Durability,
    batch: &mut Vec<(WriteBox, ReplyTx)>,
    snapshot: &Arc<SnapshotSlot<MatterReadModelSnapshot>>,
    auth_epoch_tx: &watch::Sender<u64>,
    stats: &Arc<Mutex<ActorStats>>,
    seq: &Arc<AtomicU64>,
) {
    if batch.is_empty() {
        return;
    }
    if batch_durability != *current_durability {
        let pragma = match batch_durability {
            Durability::Transient => "PRAGMA synchronous=NORMAL",
            Durability::Strong => "PRAGMA synchronous=FULL",
        };
        if let Err(err) = conn.execute_batch(pragma) {
            let actor_err = ActorError::from_sql(err);
            record_error_stats(stats, &actor_err, batch.len() as u64);
            for (_, reply) in batch.drain(..) {
                let _ = reply.send(Err(actor_err.clone()));
            }
            return;
        }
        *current_durability = batch_durability;
    }

    let tx = match conn.transaction_with_behavior(TransactionBehavior::Immediate) {
        Ok(tx) => tx,
        Err(err) => {
            let actor_err = ActorError::from_sql(err);
            record_error_stats(stats, &actor_err, batch.len() as u64);
            for (_, reply) in batch.drain(..) {
                let _ = reply.send(Err(actor_err.clone()));
            }
            return;
        }
    };

    let mut outcomes: Vec<(ReplyTx, std::result::Result<AnyReply, ActorError>)> =
        Vec::with_capacity(batch.len());
    let mut committed_any = false;
    let mut auth_changed = false;
    let mut pending_matters = Vec::new();
    let mut pending_roster = Vec::new();
    let mut op_failed = 0u64;
    let mut busy_errors = 0u64;
    let mut locked_errors = 0u64;

    let use_savepoints = batch.len() > 1;
    for (idx, (op, reply)) in batch.drain(..).enumerate() {
        if use_savepoints {
            let sp_sql = SAVEPOINT_SQL[idx];
            let rel_sql = RELEASE_SQL[idx];
            let rb_sql = ROLLBACK_SQL[idx];
            if let Err(err) = tx.execute_batch(sp_sql) {
                let aerr = ActorError::from_sql(err);
                count_kind(&aerr, &mut busy_errors, &mut locked_errors);
                op_failed += 1;
                outcomes.push((reply, Err(aerr)));
                continue;
            }
            match op(&tx) {
                Ok((boxed, mutation)) => {
                    if let Err(err) = tx.execute_batch(rel_sql) {
                        let _ = tx.execute_batch(rb_sql);
                        let aerr = ActorError::from_sql(err);
                        count_kind(&aerr, &mut busy_errors, &mut locked_errors);
                        op_failed += 1;
                        outcomes.push((reply, Err(aerr)));
                    } else {
                        committed_any = true;
                        auth_changed |= mutation.auth_changed;
                        pending_matters.extend(mutation.updated_matters);
                        pending_roster.extend(mutation.updated_roster);
                        outcomes.push((reply, Ok(boxed)));
                    }
                }
                Err(aerr) => {
                    let _ = tx.execute_batch(rb_sql);
                    count_kind(&aerr, &mut busy_errors, &mut locked_errors);
                    op_failed += 1;
                    outcomes.push((reply, Err(aerr)));
                }
            }
        } else {
            match op(&tx) {
                Ok((boxed, mutation)) => {
                    committed_any = true;
                    auth_changed |= mutation.auth_changed;
                    pending_matters.extend(mutation.updated_matters);
                    pending_roster.extend(mutation.updated_roster);
                    outcomes.push((reply, Ok(boxed)));
                }
                Err(aerr) => {
                    count_kind(&aerr, &mut busy_errors, &mut locked_errors);
                    op_failed += 1;
                    outcomes.push((reply, Err(aerr)));
                }
            }
        }
    }

    if committed_any {
        match tx.commit() {
            Ok(()) => {
                // Write-Through invariant: advance seq, memory snapshot, and
                // watch<AuthEpoch> strictly AFTER tx.commit() succeeded.
                let new_seq = seq.fetch_add(1, Ordering::AcqRel) + 1;
                let mut new_epoch = *auth_epoch_tx.borrow();
                if auth_changed {
                    new_epoch = new_epoch.saturating_add(1);
                }
                let prev = snapshot.load();
                let dv = prev.data_version;
                let matters = if pending_matters.is_empty() {
                    Arc::clone(&prev.matters)
                } else {
                    let mut map = (*prev.matters).clone();
                    for m in pending_matters {
                        map.insert(m.matter_id.clone(), m);
                    }
                    Arc::new(map)
                };
                let roster = if pending_roster.is_empty() {
                    Arc::clone(&prev.roster)
                } else {
                    let mut map = (*prev.roster).clone();
                    for (k, v) in pending_roster {
                        map.insert(k, v);
                    }
                    Arc::new(map)
                };
                snapshot.store(Arc::new(MatterReadModelSnapshot {
                    seq: new_seq,
                    auth_epoch: new_epoch,
                    data_version: dv,
                    matters,
                    roster,
                }));
                if auth_changed {
                    let _ = auth_epoch_tx.send(new_epoch);
                }
                let ok_count = outcomes.iter().filter(|(_, r)| r.is_ok()).count() as u64;
                let mut st = stats
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                st.batches_committed += 1;
                st.ops_committed += ok_count;
                st.ops_failed += op_failed;
                st.busy_errors += busy_errors;
                st.locked_errors += locked_errors;
                drop(st);
                for (reply, res) in outcomes {
                    let _ = reply.send(res);
                }
            }
            Err(err) => {
                let actor_err = ActorError::from_sql(err);
                record_error_stats(stats, &actor_err, outcomes.len() as u64);
                for (reply, _) in outcomes {
                    let _ = reply.send(Err(actor_err.clone()));
                }
            }
        }
    } else {
        let _ = tx.rollback();
        let mut st = stats
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        st.ops_failed += op_failed;
        st.busy_errors += busy_errors;
        st.locked_errors += locked_errors;
        drop(st);
        for (reply, res) in outcomes {
            let _ = reply.send(res);
        }
    }
}

fn handle_borrow_writer(
    conn: Connection,
    current_durability: &mut Durability,
    reply: mpsc::SyncSender<std::result::Result<BorrowedWriterReply, ActorError>>,
    snapshot: &Arc<SnapshotSlot<MatterReadModelSnapshot>>,
    auth_epoch_tx: &watch::Sender<u64>,
    seq: &Arc<AtomicU64>,
) -> Option<Connection> {
    if *current_durability != Durability::Strong {
        if let Err(err) = conn.execute_batch("PRAGMA synchronous=FULL") {
            let _ = reply.send(Err(ActorError::from_sql(err)));
            return Some(conn);
        }
        *current_durability = Durability::Strong;
    }
    let (ret_tx, ret_rx) = mpsc::sync_channel(1);
    let sent = reply.send(Ok(BorrowedWriterReply {
        conn,
        durability: *current_durability,
        return_tx: ret_tx,
    }));
    if sent.is_err() {
        return None;
    }
    let Ok((returned, dur, dirty)) = ret_rx.recv() else {
        return None;
    };
    *current_durability = dur;
    if dirty {
        let current_seq = seq.fetch_add(1, Ordering::AcqRel) + 1;
        let current_epoch = *auth_epoch_tx.borrow();
        if let Ok(next) = load_snapshot_from_conn(&returned, current_seq, current_epoch) {
            snapshot.store(Arc::new(next));
        }
    }
    Some(returned)
}

fn run_writer_loop(
    mut conn: Connection,
    rx: mpsc::Receiver<ActorCmd>,
    snapshot: Arc<SnapshotSlot<MatterReadModelSnapshot>>,
    auth_epoch_tx: watch::Sender<u64>,
    stats: Arc<Mutex<ActorStats>>,
    seq: Arc<AtomicU64>,
) {
    let mut current_durability = Durability::Transient;
    let mut transient_batch: Vec<(WriteBox, ReplyTx)> = Vec::with_capacity(MAX_BATCH_SIZE);
    let mut strong_batch: Vec<(WriteBox, ReplyTx)> = Vec::with_capacity(MAX_BATCH_SIZE);
    let mut deferred: VecDeque<ActorCmd> = VecDeque::new();

    'outer: loop {
        transient_batch.clear();
        strong_batch.clear();
        let first = match deferred.pop_front().or_else(|| rx.recv().ok()) {
            Some(cmd) => cmd,
            None => break,
        };
        match first {
            ActorCmd::Shutdown => break,
            ActorCmd::RefreshSnapshot { reply } => {
                let current_seq = seq.load(Ordering::Acquire);
                let current_epoch = *auth_epoch_tx.borrow();
                let res = load_snapshot_from_conn(&conn, current_seq, current_epoch).map(|next| {
                    snapshot.store(Arc::new(next));
                });
                let _ = reply.send(res);
                continue;
            }
            ActorCmd::ShrinkMemory { reply } => {
                let _ = conn.execute_batch("PRAGMA shrink_memory;");
                let _ = reply.send(());
                continue;
            }
            ActorCmd::BorrowWriter { reply } => {
                match handle_borrow_writer(
                    conn,
                    &mut current_durability,
                    reply,
                    &snapshot,
                    &auth_epoch_tx,
                    &seq,
                ) {
                    Some(c) => conn = c,
                    None => break 'outer,
                }
                continue;
            }
            ActorCmd::Write {
                durability: Durability::Transient,
                op,
                reply,
            } => transient_batch.push((op, reply)),
            ActorCmd::Write {
                durability: Durability::Strong,
                op,
                reply,
            } => strong_batch.push((op, reply)),
        }

        // Partition queued writes into separate Transient (NORMAL) and Strong
        // (FULL) batches so rare Strong ops never force fsync onto sibling
        // heartbeats in the same drained wave. Keep a short 2-pass coalesce so
        // concurrent workers batch tightly without artificial sleep latency.
        let mut shutdown_after = false;
        while transient_batch.len() + strong_batch.len() < MAX_BATCH_SIZE {
            match rx.try_recv() {
                Ok(ActorCmd::Write {
                    durability: Durability::Transient,
                    op,
                    reply,
                }) => transient_batch.push((op, reply)),
                Ok(ActorCmd::Write {
                    durability: Durability::Strong,
                    op,
                    reply,
                }) => strong_batch.push((op, reply)),
                Ok(ActorCmd::Shutdown) => {
                    shutdown_after = true;
                    break;
                }
                Ok(other) => deferred.push_back(other),
                Err(_) => break,
            }
        }

        // Accumulate Strong ops for a single batch only when queued alongside
        // heartbeats; execute Transient (NORMAL) first, then Strong (FULL).
        execute_commit_batch(
            &mut conn,
            &mut current_durability,
            Durability::Transient,
            &mut transient_batch,
            &snapshot,
            &auth_epoch_tx,
            &stats,
            &seq,
        );
        execute_commit_batch(
            &mut conn,
            &mut current_durability,
            Durability::Strong,
            &mut strong_batch,
            &snapshot,
            &auth_epoch_tx,
            &stats,
            &seq,
        );

        if shutdown_after {
            while let Some(cmd) = deferred.pop_front() {
                match cmd {
                    ActorCmd::RefreshSnapshot { reply } => {
                        let current_seq = seq.load(Ordering::Acquire);
                        let current_epoch = *auth_epoch_tx.borrow();
                        let res = load_snapshot_from_conn(&conn, current_seq, current_epoch)
                            .map(|next| snapshot.store(Arc::new(next)));
                        let _ = reply.send(res);
                    }
                    ActorCmd::ShrinkMemory { reply } => {
                        let _ = conn.execute_batch("PRAGMA shrink_memory;");
                        let _ = reply.send(());
                    }
                    ActorCmd::BorrowWriter { reply } => {
                        match handle_borrow_writer(
                            conn,
                            &mut current_durability,
                            reply,
                            &snapshot,
                            &auth_epoch_tx,
                            &seq,
                        ) {
                            Some(c) => conn = c,
                            None => break 'outer,
                        }
                    }
                    ActorCmd::Write { .. } | ActorCmd::Shutdown => {}
                }
            }
            break 'outer;
        }
    }
}

fn count_kind(err: &ActorError, busy: &mut u64, locked: &mut u64) {
    match err.kind {
        ActorErrorKind::Busy => *busy += 1,
        ActorErrorKind::Locked => *locked += 1,
        _ => {}
    }
}

fn record_error_stats(stats: &Arc<Mutex<ActorStats>>, err: &ActorError, count: u64) {
    let mut st = stats
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    st.ops_failed += count;
    match err.kind {
        ActorErrorKind::Busy => st.busy_errors += count,
        ActorErrorKind::Locked => st.locked_errors += count,
        _ => {}
    }
}

type ActorKey = (u64, u64);
static ACTORS: LazyLock<Mutex<HashMap<ActorKey, Weak<MatterActor>>>> =
    LazyLock::new(Default::default);
static STRONG_ACTORS: LazyLock<Mutex<HashMap<PathBuf, Arc<MatterActor>>>> =
    LazyLock::new(Default::default);

/// Obtain (or lazily spawn) the unique single-writer actor for `data_home`.
pub fn actor_for(data_home: &Path) -> std::result::Result<Arc<MatterActor>, ActorError> {
    let db_path = data_home.join(super::super::MATTER_DATABASE);
    if let Some(key) = crate::sqlite_file::database_identity(&db_path) {
        let mut weak_map = ACTORS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        weak_map.retain(|_, v| v.strong_count() > 0);
        if let Some(existing) = weak_map.get(&key).and_then(Weak::upgrade) {
            return Ok(existing);
        }
        drop(weak_map);
    }
    let canonical_home = data_home
        .canonicalize()
        .unwrap_or_else(|_| data_home.to_owned());
    let mut strong_map = STRONG_ACTORS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(existing) = strong_map.get(&canonical_home) {
        if let Some(key) = crate::sqlite_file::database_identity(&existing.db_path)
            && crate::sqlite_file::database_identity(&db_path) == Some(key)
        {
            return Ok(Arc::clone(existing));
        }
        existing.shutdown();
        strong_map.remove(&canonical_home);
    }
    let actor = MatterActor::open(data_home)?;
    if let Some(key) = crate::sqlite_file::database_identity(&actor.db_path) {
        ACTORS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(key, Arc::downgrade(&actor));
    }
    strong_map.insert(canonical_home, Arc::clone(&actor));
    Ok(actor)
}

/// Shrink page caches for an already-open actor without spawning one.
pub fn shrink_actor_if_open(data_home: &Path) {
    let canonical_home = data_home
        .canonicalize()
        .unwrap_or_else(|_| data_home.to_owned());
    let existing = STRONG_ACTORS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&canonical_home)
        .cloned();
    if let Some(actor) = existing {
        actor.shrink_memory();
    }
}

/// Shut down and evict the cached actor for `data_home` (used on cleanup/tests).
pub fn evict_actor(data_home: &Path) {
    let canonical_home = data_home
        .canonicalize()
        .unwrap_or_else(|_| data_home.to_owned());
    if let Some(actor) = STRONG_ACTORS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(&canonical_home)
    {
        if let Some(key) = crate::sqlite_file::database_identity(&actor.db_path) {
            ACTORS
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(&key);
        }
        actor.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn seed_actor_fixture(
        dir: &Path,
        scope: &str,
        run_count: usize,
    ) -> (String, Vec<(String, String)>) {
        let mut k = MatterKernelV10::open_live(dir).unwrap();
        let now = chrono::Utc::now().timestamp_millis();
        let bot = uuid::Uuid::new_v4().to_string();
        let logical = k
            .initialize_workspace(
                super::super::Fence {
                    workspace: scope,
                    owner: "host-bench",
                    generation: 1,
                    now,
                },
                now + 600_000,
                &bot,
            )
            .unwrap();
        let mut runs = Vec::with_capacity(run_count);
        for i in 0..run_count {
            let matter_id = format!("m-{i}");
            let run_id = format!("r-{i}");
            let session_id = format!("s-{i}");
            k.initialize_run(
                super::super::Operation {
                    fence: super::super::Fence {
                        workspace: scope,
                        owner: "host-bench",
                        generation: 1,
                        now,
                    },
                    key: &format!("init-{i}"),
                },
                &logical,
                super::super::Run {
                    matter: &matter_id,
                    run: &run_id,
                    epoch: 0,
                    version: 1,
                },
                &session_id,
                &serde_json::json!({
                    "deliveryContract": "research_report",
                    "executionMode": "read_only",
                    "isolation": "none"
                }),
                600_000,
            )
            .unwrap();
            runs.push((matter_id, run_id));
        }
        (bot, runs)
    }

    #[test]
    fn write_through_never_advances_seq_on_failed_commit() {
        let dir = tempfile::tempdir().unwrap();
        let (_bot, _runs) = seed_actor_fixture(dir.path(), "ws-wt", 1);
        let actor = MatterActor::open(dir.path()).unwrap();
        let before = actor.current_seq();
        let err = actor.write::<()>(Durability::Strong, |_conn| {
            Err(ActorError {
                kind: ActorErrorKind::Invalid,
                message: "boom".into(),
            })
        });
        assert!(err.is_err());
        assert_eq!(actor.current_seq(), before);
        assert_eq!(actor.snapshot().seq, before);
        actor.shutdown();
    }

    #[test]
    fn bench_sqlite_actor_8_workers_10k_zero_busy() {
        let dir = tempfile::tempdir().unwrap();
        let scope = "ws-bench";
        let (_bot, runs) = seed_actor_fixture(dir.path(), scope, 8);
        let actor = MatterActor::open(dir.path()).unwrap();
        let now = chrono::Utc::now().timestamp_millis();

        // Also spin up a real concurrent vault.sqlite writer and snapshot reader.
        let vault_home = dir.path().to_owned();
        let vault_stop = Arc::new(AtomicBool::new(false));
        let vault_stop_t = Arc::clone(&vault_stop);
        let vault_thread = std::thread::spawn(move || {
            let mut n = 0u64;
            if let Ok(conn) = crate::policy::vault_store::open_vault_write(&vault_home) {
                while !vault_stop_t.load(Ordering::Relaxed) {
                    let _ = conn.execute(
                        "INSERT INTO vault_meta(key, value) VALUES(?1, ?2)
                         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                        params![format!("bench_k_{}", n % 4), n.to_string()],
                    );
                    n += 1;
                    if n.is_multiple_of(32) {
                        std::thread::yield_now();
                    }
                }
            }
            n
        });

        let read_stop = Arc::new(AtomicBool::new(false));
        let read_stop_t = Arc::clone(&read_stop);
        let read_actor = Arc::clone(&actor);
        let read_thread = std::thread::spawn(move || {
            let mut reads = 0u64;
            while !read_stop_t.load(Ordering::Relaxed) {
                let snap = read_actor.snapshot();
                assert!(snap.seq <= read_actor.current_seq());
                reads += 1;
            }
            reads
        });

        let workers = 8usize;
        let ops_per_worker = 1_250usize; // 8 * 1,250 = 10,000 total ops
        let latencies = Arc::new(Mutex::new(Vec::<u64>::with_capacity(
            workers * ops_per_worker,
        )));
        let started = Instant::now();
        let mut handles = Vec::with_capacity(workers);

        for (w, (_, run_id_ref)) in runs.iter().enumerate().take(workers) {
            let actor = Arc::clone(&actor);
            let run_id = run_id_ref.clone();
            let latencies = Arc::clone(&latencies);
            handles.push(std::thread::spawn(move || {
                let mut local_lat = Vec::with_capacity(ops_per_worker);
                for i in 0..ops_per_worker {
                    let t0 = Instant::now();
                    let beat_ms = now + i as i64;
                    let res = if i % 10 == 0 {
                        // Mixed Strong write (10%) to prove tiered durability batching works.
                        let run_id_c = run_id.clone();
                        actor.write(Durability::Strong, move |conn| {
                            conn.prepare_cached(
                                "UPDATE matter_run_leases SET heartbeat_at_ms=?1, updated_at=?2 WHERE run_id=?3",
                            )
                            .map_err(ActorError::from_sql)?
                            .execute(params![beat_ms, beat_ms.to_string(), run_id_c])
                            .map_err(ActorError::from_sql)?;
                            Ok((beat_ms, false))
                        })
                    } else {
                        actor.heartbeat_run_lease(
                            scope,
                            &run_id,
                            1,
                            beat_ms,
                            "host-bench",
                            1,
                        )
                    };
                    assert!(res.is_ok(), "worker {w} op {i} failed: {res:?}");
                    local_lat.push(t0.elapsed().as_micros() as u64);
                }
                latencies.lock().unwrap().extend(local_lat);
            }));
        }

        for h in handles {
            h.join().unwrap();
        }
        let elapsed = started.elapsed();
        vault_stop.store(true, Ordering::Release);
        read_stop.store(true, Ordering::Release);
        let vault_ops = vault_thread.join().unwrap();
        let auth_reads = read_thread.join().unwrap();

        let mut all = latencies.lock().unwrap().clone();
        all.sort_unstable();
        let total = all.len();
        let p50 = all[total / 2];
        let p99 = all[(total * 99) / 100];
        let max = *all.last().unwrap();
        let ops_per_sec = total as f64 / elapsed.as_secs_f64();
        let st = actor.stats();

        println!(
            "bench_sqlite_actor_8_workers_10k_zero_busy: ops={total} elapsed={:.3}s ops/s={ops_per_sec:.0} p50={p50}us p99={p99}us max={max}us batches={} busy={} locked={} vault_ops={vault_ops} auth_reads={auth_reads}",
            elapsed.as_secs_f64(),
            st.batches_committed,
            st.busy_errors,
            st.locked_errors,
        );
        assert_eq!(total, 10_000);
        assert_eq!(st.ops_committed, 10_000);
        assert_eq!(st.ops_failed, 0);
        assert_eq!(st.busy_errors, 0, "SQLITE_BUSY must be 0");
        assert_eq!(st.locked_errors, 0, "SQLITE_LOCKED must be 0");
        assert!(actor.current_seq() >= 1);
        actor.shutdown();
    }
}

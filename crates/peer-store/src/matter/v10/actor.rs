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
//!   failures via `SAVEPOINT` only while the original transaction survives.
//! - Tiered durability: pure `Transient` batches (heartbeats / lease renewals)
//!   commit under `PRAGMA synchronous=NORMAL`; any batch containing at least
//!   one `Strong` op (permission / settlement / Evidence / DecisionGate)
//!   promotes the entire batch to `PRAGMA synchronous=FULL` before commit.
//! - Write-Through only: `seq`, `auth_epoch`, and the immutable memory snapshot
//!   advance STRICTLY AFTER `tx.commit()` returns `Ok(())`.
//! - Current observations use independent transactions. Only the writer may
//!   compare its data_version and publish a new actor snapshot.

use super::{Error, MatterKernelV10, upgrade, version};
#[cfg(test)]
use rusqlite::OpenFlags;
use rusqlite::{Connection, OptionalExtension, params};
mod directory;
pub mod send_record;
pub use directory::{DirectoryEntry, DirectoryReader};
mod readers;
pub(in crate::matter) use readers::RoPool;
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, Mutex, RwLock, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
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

mod batch;
type AnyReply = Box<dyn std::any::Any + Send>;
type WriteBox = Box<dyn FnOnce(&Connection) -> Result<(AnyReply, bool), ActorError> + Send>;
type ReplyTx = mpsc::SyncSender<std::result::Result<AnyReply, ActorError>>;

mod lease;
enum ActorCmd {
    Write {
        durability: Durability,
        op: WriteBox,
        reply: ReplyTx,
    },
    BorrowWriter {
        reply: mpsc::SyncSender<std::result::Result<lease::Loan, ActorError>>,
    },

    ShrinkMemory {
        reply: mpsc::SyncSender<()>,
    },
    Shutdown,
}

/// Formats a signed 64-bit integer into a stack buffer with zero heap allocation.
fn format_i64_stack(value: i64, buf: &mut [u8; 24]) -> &str {
    use std::io::Write;
    let mut cursor = std::io::Cursor::new(&mut buf[..]);
    let _ = write!(cursor, "{value}");
    let len = cursor.position() as usize;
    std::str::from_utf8(&buf[..len]).unwrap_or("0")
}

fn open_writer_conn(
    data_home: &Path,
    path: &Path,
) -> std::result::Result<(Connection, std::fs::File, readers::Source), ActorError> {
    // Run existing live header/schema admission once at actor startup.
    let kernel = MatterKernelV10::open_live(data_home).map_err(ActorError::from_kernel)?;
    let source = readers::Source::capture(path)?;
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
         PRAGMA cache_size=-12288;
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
    source.verify(path)?;
    Ok((conn, guard, source))
}

fn summary(r: &rusqlite::Row<'_>) -> rusqlite::Result<MatterSummary> {
    Ok(MatterSummary {
        matter_id: r.get(0)?,
        scope: r.get(1)?,
        number: r.get(2)?,
        status: r.get(3)?,
        revision: r.get(4)?,
        active_run_id: r.get(5)?,
        changed_at: r.get(6)?,
    })
}
type Contents = (
    BTreeMap<String, MatterSummary>,
    BTreeMap<(String, String), String>,
);
fn read_contents_in(conn: &rusqlite::Transaction<'_>) -> Result<Contents, ActorError> {
    let mut matters = BTreeMap::new();
    {
        let mut stmt = conn
            .prepare_cached(
                "SELECT matter_id, scope, number, status, revision, active_run_id, changed_at
                 FROM main.matters",
            )
            .map_err(ActorError::from_sql)?;
        let rows = stmt.query_map([], summary).map_err(ActorError::from_sql)?;
        for row in rows {
            let summary = row.map_err(ActorError::from_sql)?;
            matters.insert(summary.matter_id.clone(), summary);
        }
    }
    let mut roster = BTreeMap::new();
    {
        let mut stmt = conn
            .prepare_cached(
                "SELECT workspace_id, bot_id, logical_conversation_id FROM main.logical_conversations",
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
    Ok((matters, roster))
}

// A checked observation may validate a publication, never rebuild or restamp it.
fn confirms(conn: &Connection, published: &MatterReadModelSnapshot) -> Result<bool, ActorError> {
    let tx = conn.unchecked_transaction().map_err(ActorError::from_sql)?;
    version(&tx).map_err(ActorError::from_kernel)?;
    let mut stmt=tx.prepare_cached("SELECT matter_id,scope,number,status,revision,active_run_id,changed_at FROM main.matters ORDER BY matter_id").map_err(ActorError::from_sql)?;
    let mut rows = stmt.query_map([], summary).map_err(ActorError::from_sql)?;
    for expected in published.matters.values() {
        if rows
            .next()
            .transpose()
            .map_err(ActorError::from_sql)?
            .as_ref()
            != Some(expected)
        {
            return Ok(false);
        }
    }
    if rows
        .next()
        .transpose()
        .map_err(ActorError::from_sql)?
        .is_some()
    {
        return Ok(false);
    }
    let mut stmt=tx.prepare_cached("SELECT workspace_id,bot_id,logical_conversation_id FROM main.logical_conversations ORDER BY workspace_id,bot_id").map_err(ActorError::from_sql)?;
    let mut rows = stmt.query([]).map_err(ActorError::from_sql)?;
    for ((w, b), l) in published.roster.iter() {
        let Some(row) = rows.next().map_err(ActorError::from_sql)? else {
            return Ok(false);
        };
        for (i, expected) in [w, b, l].into_iter().enumerate() {
            if expected.trim().is_empty()
                || expected.contains('\0')
                || row.get::<_, String>(i).map_err(ActorError::from_sql)? != *expected
            {
                return Ok(false);
            }
        }
    }
    Ok(rows.next().map_err(ActorError::from_sql)?.is_none())
}

fn load_snapshot_from_conn(
    conn: &Connection,
    seq: u64,
    auth_epoch: u64,
) -> std::result::Result<MatterReadModelSnapshot, ActorError> {
    let tx = conn.unchecked_transaction().map_err(ActorError::from_sql)?;
    let data_version: i64 = conn
        .prepare_cached("PRAGMA data_version")
        .map_err(ActorError::from_sql)?
        .query_row([], |r| r.get(0))
        .map_err(ActorError::from_sql)?;
    let (matters, roster) = read_contents_in(&tx)?;
    tx.commit().map_err(ActorError::from_sql)?;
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
    ro_pool: Arc<RoPool>,
    stats: Arc<Mutex<ActorStats>>,
    closed: AtomicBool,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl MatterActor {
    pub fn open(data_home: &Path) -> std::result::Result<Arc<Self>, ActorError> {
        let db_path = data_home.join(super::super::MATTER_DATABASE);
        let (conn, guard, source) = open_writer_conn(data_home, &db_path)?;
        let ro_pool = RoPool::existing(data_home)?;
        source.verify(&db_path)?;
        let initial = load_snapshot_from_conn(&conn, 0, 0)?;
        ro_pool.verify()?;
        let snapshot = Arc::new(SnapshotSlot::new(initial));
        let (auth_epoch_tx, _) = watch::channel(0u64);
        let stats = Arc::new(Mutex::new(ActorStats::default()));

        let (tx, rx) = mpsc::sync_channel::<ActorCmd>(WRITER_QUEUE_CAPACITY);

        let publisher = Publisher {
            readers: ro_pool.clone(),
            snapshot: snapshot.clone(),
            auth_epoch_tx: auth_epoch_tx.clone(),
            stats: stats.clone(),
        };
        let thread = std::thread::Builder::new()
            .name("peer-sqlite-actor".into())
            .spawn(move || {
                // Hold the shared cutover lock even while lending the writer.
                let _version_guard = guard;
                run_writer_loop(conn, rx, publisher);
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
            closed: AtomicBool::new(false),
            thread: Mutex::new(Some(thread)),
        }))
    }

    pub fn snapshot(&self) -> Arc<MatterReadModelSnapshot> {
        self.snapshot.load()
    }

    /// Compatibility only. A current read may confirm a published value, but
    /// cannot attach the writer's seq/epoch to different, externally written rows.
    pub fn snapshot_checked(&self) -> Result<Arc<MatterReadModelSnapshot>, ActorError> {
        lease::check_entry()?;
        let publication = self.snapshot.clone();
        self.ro_pool.run(
            crate::ReadDeadline::after(Duration::from_secs(5)),
            move |k| {
                let db = &k.db;
                let published = publication.load();
                if published.data_version < 0
                    || !confirms(db, &published)?
                    || !Arc::ptr_eq(&published, &publication.load())
                {
                    return Err(store_error("snapshot_unconfirmed"));
                }
                Ok(published)
            },
        )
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
        self.snapshot.load().seq
    }

    #[cfg(test)]
    fn read<T>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, ActorError>,
    ) -> Result<T, ActorError> {
        self.ro_pool.compat(None, f)
    }

    #[cfg(test)]
    fn read_compat<T>(
        &self,
        bot: Option<&str>,
        f: impl FnOnce(&Connection) -> Result<T, ActorError>,
    ) -> Result<T, ActorError> {
        self.ro_pool.compat(bot, f)
    }

    pub(in crate::matter) fn observe<T: Send + 'static>(
        &self,
        query: impl FnOnce(&MatterKernelV10) -> super::Result<T> + Send + 'static,
    ) -> Result<T, ActorError> {
        self.ro_pool.run(
            crate::ReadDeadline::after(Duration::from_secs(5)),
            move |k| k.read_versioned(query).map_err(ActorError::from_kernel),
        )
    }

    pub fn read_logical_for_bot(
        &self,
        workspace_id: &str,
        bot_id: &str,
    ) -> Result<Option<String>, ActorError> {
        let (workspace_id, bot_id) = (workspace_id.to_owned(), bot_id.to_owned());
        self.observe(move |k| k.logical_for_bot_in(&workspace_id, &bot_id))
    }

    pub fn list_matters_fast(&self, scope: &str) -> Result<Vec<MatterSummary>, ActorError> {
        if scope.trim().is_empty() {
            return Err(ActorError::from_kernel(Error::Invalid));
        }
        let scope = scope.to_owned();
        self.observe(move |k| {
            let mut stmt = k.db.prepare_cached(
                "SELECT matter_id,scope,number,status,revision,active_run_id,changed_at
                 FROM main.matters WHERE scope=? ORDER BY matter_id",
            )?;
            Ok(stmt
                .query_map([scope], summary)?
                .collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    pub fn get_matter_summary(
        &self,
        scope: &str,
        matter_id: &str,
    ) -> Result<Option<MatterSummary>, ActorError> {
        if scope.trim().is_empty() || matter_id.trim().is_empty() {
            return Err(ActorError::from_kernel(Error::Invalid));
        }
        let (scope, matter_id) = (scope.to_owned(), matter_id.to_owned());
        self.observe(move |k| {
            let mut stmt = k.db.prepare_cached(
                "SELECT matter_id,scope,number,status,revision,active_run_id,changed_at
                 FROM main.matters WHERE scope=? AND matter_id=?",
            )?;
            Ok(stmt.query_row([scope, matter_id], summary).optional()?)
        })
    }

    /// The compatibility endpoint cannot manufacture a publication for an
    /// external commit. Only the original writer advances its watermarks.
    pub fn refresh_snapshot(&self) -> Result<(), ActorError> {
        self.snapshot_checked().map(|_| ())
    }

    /// Borrow the actor's persistent RW connection (with `compat.sql` and
    /// immutability temp triggers already installed) on the caller's stack so
    /// non-`'static` closures run with zero `open_live`, zero `compat.sql`
    /// rebuild, and zero cross-connection SQLite lock contention.
    /// The legacy dirty flag is not commit evidence. Keep SQLite hooks and
    /// the connection on the caller thread until this synchronous loan ends.
    pub fn with_writer<T>(
        &self,
        bot: Option<&str>,
        f: impl FnOnce(&mut Connection) -> std::result::Result<(T, bool), ActorError>,
    ) -> std::result::Result<T, ActorError> {
        let (result, committed) = self.loan(|kernel| {
            let conn = &mut kernel.db;
            conn.prepare_cached("DELETE FROM caller")
                .and_then(|mut s| s.execute([]))
                .map_err(ActorError::from_sql)?;
            if let Some(b) = bot {
                conn.prepare_cached("INSERT INTO caller VALUES(?1)")
                    .and_then(|mut s| s.execute([b]))
                    .map_err(ActorError::from_sql)?;
            }
            f(conn)
        })?;
        match result {
            Err(e) if committed && e.is_transient_lock() => Err(store_error(format!(
                "committed_before_error: {}",
                e.message
            ))),
            other => other.map(|(value, _)| value),
        }
    }

    /// Execute a `MatterKernelV10` closure directly on the actor's single-writer
    /// WAL connection without calling `open_live` or contending with other
    /// writers (ADR 176 §4.3). Never hold across `.await`.
    pub fn with_kernel<T>(
        &self,
        _dirty_on_ok: bool,
        f: impl FnOnce(&mut MatterKernelV10) -> super::Result<T>,
    ) -> super::Result<T> {
        let (result, committed) = self.loan(f).map_err(|err| match err.kind {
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
        match result {
            Err(e) if committed && e.is_busy() => Err(Error::Unknown),
            other => other,
        }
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
        lease::check_entry()?;
        self.ro_pool.verify()?;
        let op: WriteBox = Box::new(move |conn| {
            let (value, auth_changed) = f(conn)?;
            Ok((Box::new(value) as AnyReply, auth_changed))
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
        let workspace = workspace_id.to_owned();
        let logical = logical_conversation_id.map(str::to_owned);
        self.observe(move |k| {
            crate::matter::v11::has_active_foreground_attempt(&k.db, &workspace, logical.as_deref())
        })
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
        let (scope, target_id) = (scope.to_owned(), target_id.to_owned());
        self.observe(move |k| {
            let head =
                crate::matter::v11::get_delivery_head(&k.db, &scope, target_kind, &target_id)?;
            let items =
                crate::matter::v11::list_queued_deliveries(&k.db, &scope, target_kind, &target_id)?;
            Ok((head, items))
        })
    }

    pub fn get_delivery_head(
        &self,
        scope: &str,
        target_kind: crate::matter::v11::DeliveryTargetKind,
        target_id: &str,
    ) -> std::result::Result<Option<crate::matter::v11::WorkerDeliveryHead>, ActorError> {
        let (scope, target_id) = (scope.to_owned(), target_id.to_owned());
        self.observe(move |k| {
            crate::matter::v11::get_delivery_head(&k.db, &scope, target_kind, &target_id)
        })
    }

    /// ADR 176 lock-free CQRS read of the unified execution slot, queue, and
    /// orthogonal background coordination summary.
    pub fn read_projected_slot_snapshot(
        &self,
        scope: &str,
        target_kind: crate::matter::v11::DeliveryTargetKind,
        target_id: &str,
    ) -> std::result::Result<crate::matter::v11::ProjectedSlotSnapshot, ActorError> {
        let (scope, target_id) = (scope.to_owned(), target_id.to_owned());
        self.observe(move |k| {
            crate::matter::v11::read_projected_slot_snapshot(&k.db, &scope, target_kind, &target_id)
        })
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
    pub(in crate::matter) fn writer_generation(
        &self,
        scope: &str,
    ) -> Result<Option<i64>, ActorError> {
        let scope = scope.to_owned();
        self.observe(move |k| {
            Ok(k.db
                .prepare_cached("SELECT generation FROM workspace_writer WHERE workspace_id=?1")?
                .query_row([scope], |r| r.get::<_, i64>(0))
                .optional()?)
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
        self.ro_pool.close();
        let _ = self.tx.send(ActorCmd::Shutdown);
        let handle = self
            .thread
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }
}

impl Drop for MatterActor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn store_error(message: impl Into<String>) -> ActorError {
    ActorError {
        kind: ActorErrorKind::Store,
        message: message.into(),
    }
}

struct Publisher {
    readers: Arc<RoPool>,
    snapshot: Arc<SnapshotSlot<MatterReadModelSnapshot>>,
    auth_epoch_tx: watch::Sender<u64>,
    stats: Arc<Mutex<ActorStats>>,
}

impl Publisher {
    fn publish(&self, db: &Connection, invalidate: bool, reload: bool) -> Result<(), ActorError> {
        let prev = self.snapshot.load();
        let epoch = prev.auth_epoch + u64::from(invalidate);
        // Heartbeats and queue-only mutations need no full table scans.
        // Compare data_version only on this same persistent writer handle.
        let next = if reload
            || db
                .pragma_query_value(None, "data_version", |r| r.get::<_, i64>(0))
                .map_err(ActorError::from_sql)?
                != prev.data_version
        {
            load_snapshot_from_conn(db, prev.seq + 1, epoch)?
        } else {
            MatterReadModelSnapshot {
                seq: prev.seq + 1,
                auth_epoch: epoch,
                ..(*prev).clone()
            }
        };
        self.readers.verify_source()?;
        self.snapshot.store(Arc::new(next));
        if invalidate {
            self.auth_epoch_tx.send_replace(epoch);
        }
        Ok(())
    }

    // No guessed commit sequence and no stale authority on an unusable writer.
    fn invalidate(&self) {
        let prev = self.snapshot.load();
        let epoch = prev.auth_epoch + 1;
        self.snapshot.store(Arc::new(MatterReadModelSnapshot {
            seq: prev.seq,
            auth_epoch: epoch,
            data_version: -1,
            ..Default::default()
        }));
        self.auth_epoch_tx.send_replace(epoch);
        self.readers.close();
    }
}

fn run_writer_loop(mut conn: Connection, rx: mpsc::Receiver<ActorCmd>, publisher: Publisher) {
    lease::mark_actor_thread();
    let mut durability = Durability::Transient;
    let mut pending = None;
    let mut writes = Vec::with_capacity(MAX_BATCH_SIZE);
    while let Some(cmd) = pending.take().or_else(|| rx.recv().ok()) {
        if !matches!(cmd, ActorCmd::Shutdown) && publisher.readers.verify_source().is_err() {
            publisher.invalidate();
            break;
        }
        match cmd {
            ActorCmd::Shutdown => break,
            ActorCmd::ShrinkMemory { reply } => {
                let _ = conn.execute_batch("PRAGMA shrink_memory;");
                let _ = reply.send(());
            }
            ActorCmd::BorrowWriter { reply } => {
                if durability != Durability::Strong {
                    if let Err(err) = conn.execute_batch("PRAGMA synchronous=FULL") {
                        let _ = reply.send(Err(ActorError::from_sql(err)));
                        continue;
                    }
                    durability = Durability::Strong;
                }
                match lease::serve(conn, reply, &publisher) {
                    Some(c) => conn = c,
                    None => break,
                }
            }
            ActorCmd::Write {
                durability: first,
                op,
                reply,
            } => {
                writes.push((op, reply));
                let mut tier = first;
                // Preserve admission order and borrow/read barriers. Promote a
                // mixed wave to FULL so loss cannot spill into a second batch.
                while writes.len() < MAX_BATCH_SIZE {
                    match rx.try_recv() {
                        Ok(ActorCmd::Write {
                            durability,
                            op,
                            reply,
                        }) => {
                            tier = tier.max(durability);
                            writes.push((op, reply));
                        }
                        Ok(other) => {
                            pending = Some(other);
                            break;
                        }
                        Err(_) => break,
                    }
                }
                if tier != durability {
                    let sql = match tier {
                        Durability::Strong => "PRAGMA synchronous=FULL",
                        Durability::Transient => "PRAGMA synchronous=NORMAL",
                    };
                    if let Err(e) = conn.execute_batch(sql) {
                        let err = ActorError::from_sql(e);
                        record_error_stats(&publisher.stats, &err, writes.len() as u64);
                        for (_, reply) in writes.drain(..) {
                            let _ = reply.send(Err(err.clone()));
                        }
                        continue;
                    }
                    durability = tier;
                }
                if !batch::execute(&conn, &mut writes, &publisher) {
                    break;
                }
            }
        }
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

static STRONG_ACTORS: LazyLock<Mutex<HashMap<PathBuf, Arc<MatterActor>>>> =
    LazyLock::new(Default::default);

/// Serialize first open per root. No shared registry lock spans SQLite or join.
pub fn actor_for(data_home: &Path) -> Result<Arc<MatterActor>, ActorError> {
    let home = data_home
        .canonicalize()
        .unwrap_or_else(|_| data_home.to_owned());
    let gate = actor_gate(&home);
    let _opening = gate.lock().unwrap_or_else(|p| p.into_inner());
    let existing = STRONG_ACTORS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&home)
        .cloned();
    if let Some(actor) = existing {
        actor.ro_pool.verify()?;
        return Ok(actor);
    }
    let actor = MatterActor::open(&home)?;
    let mut actors = STRONG_ACTORS.lock().unwrap_or_else(|p| p.into_inner());
    actors.insert(home, actor.clone());
    Ok(actor)
}

fn actor_gate(home: &Path) -> Arc<Mutex<()>> {
    type Gates = HashMap<PathBuf, Weak<Mutex<()>>>;
    static GATES: LazyLock<Mutex<Gates>> = LazyLock::new(Default::default);
    let mut gates = GATES.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(existing) = gates.get(home).and_then(Weak::upgrade) {
        return existing;
    }
    gates.retain(|_, v| v.strong_count() > 0);
    let gate = Arc::new(Mutex::new(()));
    gates.insert(home.to_owned(), Arc::downgrade(&gate));
    gate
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
    let gate = actor_gate(&canonical_home);
    let _opening = gate.lock().unwrap_or_else(|p| p.into_inner());
    let actor = STRONG_ACTORS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&canonical_home)
        .cloned();
    drop(_opening);
    if let Some(actor) = actor {
        actor.shutdown();
        let mut actors = STRONG_ACTORS.lock().unwrap_or_else(|p| p.into_inner());
        if actors
            .get(&canonical_home)
            .is_some_and(|current| Arc::ptr_eq(current, &actor))
        {
            actors.remove(&canonical_home);
        }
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

#[cfg(test)]
mod atomicity;

pub(super) use readers::Source;
pub(super) fn read_source(path: &Path) -> super::Result<Source> {
    readers::Source::capture(path).map_err(Into::into)
}
type LogicalMap = HashMap<(String, String), String>;
pub(super) fn all_logical(home: &Path) -> super::Result<Arc<LogicalMap>> {
    let pool = RoPool::route(home)?;
    let prior = pool.prior.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let previous = prior.clone();
    let observed=pool.run(crate::ReadDeadline::after(Duration::from_secs(5)), move |k| {
        let tx=k.db.unchecked_transaction().map_err(ActorError::from_sql)?;
        version(&tx).map_err(ActorError::from_kernel)?;
        // The legacy API needs every key. Compare the complete current cursor
        // to the caller-held map before deciding whether to allocate a new one.
        if let Some(old)=previous.upgrade() {
            let mut stmt=tx.prepare_cached("SELECT workspace_id,bot_id,logical_conversation_id FROM main.logical_conversations").map_err(ActorError::from_sql)?;
            let mut rows=stmt.query([]).map_err(ActorError::from_sql)?;
            let mut count=0;
            let mut equal=true;
            while let Some(row)=rows.next().map_err(ActorError::from_sql)? {
                let key=(row.get(0).map_err(ActorError::from_sql)?,row.get(1).map_err(ActorError::from_sql)?);
                let value:String=row.get(2).map_err(ActorError::from_sql)?;
                if old.get(&key)!=Some(&value){equal=false;break;}
                count+=1;
            }
            if equal && count==old.len(){return Ok(old);}
        }
        k.logical_for_bots_unchecked().map(Arc::new).map_err(ActorError::from_kernel)
    })?;
    let mut latest = pool.prior.lock().unwrap_or_else(|p| p.into_inner());
    if Weak::ptr_eq(&prior, &latest) {
        *latest = Arc::downgrade(&observed);
    }
    Ok(observed)
}

#[cfg(test)]
mod receipt_order {
    use super::*;
    use crate::matter::{v10::Fence, v11::*};

    // Queue both Strong items behind a single loan. No sleep, scheduling
    // assumption or observation between the two savepoints is required.
    #[test]
    fn negative_settlement_and_cancel_keep_distinct_counts_in_one_commit() {
        for cancel_first in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let mut kernel = MatterKernelV10::open_live(home.path()).unwrap();
            let logical = kernel
                .initialize_workspace(
                    Fence {
                        workspace: "w",
                        owner: "host",
                        generation: 1,
                        now: 1000,
                    },
                    600_000,
                    "bot",
                )
                .unwrap();
            drop(kernel);
            let actor = MatterActor::open(home.path()).unwrap();
            let kind = DeliveryTargetKind::MainChat;
            actor
                .set_slot_phase(
                    "w".into(),
                    kind,
                    logical.clone(),
                    ExecutionSlotPhase::StreamingOrTools,
                    Some("turn".into()),
                    Some(true),
                    Some(QueueDrainPolicy::Auto),
                    None,
                    Some("epoch".into()),
                    DeliveryEngineKind::Codex,
                    true,
                    1100,
                )
                .unwrap();
            let mut cmd = EnqueueDeliveryCmd {
                delivery_id: "q0".into(),
                scope: "w".into(),
                target_kind: kind,
                target_id: logical.clone(),
                matter_id: None,
                run_id: None,
                session_id: Some(logical.clone()),
                sender_kind: DeliverySenderKind::User,
                sender_ref: "owner:desktop".into(),
                intent: DeliveryIntent::Followup,
                body_text: " first ".into(),
                attachments_json: "[]".into(),
                engine_kind: DeliveryEngineKind::Codex,
                supports_mid_turn_steer: true,
                ack_unknown_risk: false,
                interrupt_requested: false,
                write_mode: false,
                claim_owner: "main_chat:epoch".into(),
                claim_ttl_ms: 120_000,
                now_ms: 1200,
            };
            let EnqueueDeliveryOutcome::QueuedForNextTurn { row: original, .. } =
                actor.admit_main_chat_delivery(cmd.clone(), true).unwrap()
            else {
                panic!("first")
            };
            cmd.delivery_id = "live".into();
            cmd.intent = DeliveryIntent::Steer;
            cmd.body_text = " second ".into();
            cmd.now_ms = 1250;
            let EnqueueDeliveryOutcome::SteerLiveTicket { row: ticket, .. } =
                actor.admit_main_chat_delivery(cmd.clone(), true).unwrap()
            else {
                panic!("claim")
            };
            // The harness owns the fresh ticket and never calls a dispatcher.
            let before = actor
                .read_projected_slot_snapshot("w", kind, &logical)
                .unwrap();
            let stats = actor.stats();
            let replies = actor
                .with_writer(None, |_| {
                    let mut replies = Vec::new();
                    for cancel in [cancel_first, !cancel_first] {
                        let (reply, rx) = mpsc::sync_channel(1);
                        let id = logical.clone();
                        let row = ticket.clone();
                        let version = original.version;
                        let op: WriteBox = Box::new(move |db| {
                            if cancel {
                                let result = apply_queue_action(
                                    db,
                                    &QueueActionCmd {
                                        scope: "w".into(),
                                        target_kind: kind,
                                        target_id: id.clone(),
                                        claim_owner: "supervisor:1".into(),
                                        claim_ttl_ms: 120_000,
                                        now_ms: 1300,
                                        action: QueueActionKind::Cancel {
                                            delivery_id: "q0".into(),
                                            expected_version: version,
                                        },
                                    },
                                )
                                .map_err(ActorError::from_kernel)?;
                                assert!(matches!(result, QueueActionOutcome::Applied { .. }));
                            } else {
                                settle_steer(
                                    db,
                                    &row,
                                    Some("turn"),
                                    SteerReceipt::NotDispatched,
                                    1300,
                                )
                                .map_err(ActorError::from_kernel)?;
                            }
                            let count = count_queued_for_target(db, "w", kind, &id)
                                .map_err(ActorError::from_kernel)?;
                            let snapshot = read_projected_slot_snapshot(db, "w", kind, &id)
                                .map_err(ActorError::from_kernel)?;
                            Ok((Box::new((count, snapshot)), false))
                        });
                        actor
                            .tx
                            .send(ActorCmd::Write {
                                durability: Durability::Strong,
                                op,
                                reply,
                            })
                            .unwrap();
                        replies.push(rx);
                    }
                    Ok((replies, false))
                })
                .unwrap();
            let receipts: Vec<_> = replies
                .into_iter()
                .map(|rx| {
                    *rx.recv()
                        .unwrap()
                        .unwrap()
                        .downcast::<(usize, ProjectedSlotSnapshot)>()
                        .unwrap()
                })
                .collect();
            assert_eq!(actor.stats().batches_committed, stats.batches_committed + 1);
            assert_eq!(actor.stats().ops_committed, stats.ops_committed + 2);
            assert_eq!(receipts[0].0, if cancel_first { 0 } else { 2 });
            assert_eq!(receipts[1].0, 1);
            let (count, settled) = &receipts[usize::from(cancel_first)];
            assert_eq!(*count, if cancel_first { 1 } else { 2 });
            assert_eq!(
                receipts[0].1.slot.state_revision,
                before.slot.state_revision + 1
            );
            assert_eq!(
                receipts[1].1.slot.state_revision,
                before.slot.state_revision + 2
            );
            assert_eq!(settled.items[0].delivery_status, DeliveryStatus::Queued);
            assert_eq!(settled.items[0].version, ticket.version + 1);
            assert_eq!(settled.items[0].seq, ticket.seq);
            assert_eq!(settled.items[0].body_text, ticket.body_text);
            assert_eq!(settled.items[0].attachments_json, ticket.attachments_json);
            if !cancel_first {
                assert_eq!(settled.items[1], original);
            }
            let db = Connection::open_with_flags(actor.db_path(), OpenFlags::SQLITE_OPEN_READ_ONLY)
                .unwrap();
            for _ in 0..2 {
                let tx = db.unchecked_transaction().unwrap();
                let current = read_projected_slot_snapshot(&tx, "w", kind, &logical).unwrap();
                assert_eq!(current, receipts[1].1);
                assert_eq!(
                    count_queued_for_target(&tx, "w", kind, &logical).unwrap(),
                    1
                );
                assert_eq!(
                    get_delivery_by_id(&tx, "q0")
                        .unwrap()
                        .unwrap()
                        .delivery_status,
                    DeliveryStatus::Cancelled
                );
                assert_eq!(
                    get_delivery_by_id(&tx, "live").unwrap().as_ref(),
                    Some(&settled.items[0])
                );
            }
            assert!(matches!(
                actor.admit_main_chat_delivery(cmd, true).unwrap(),
                EnqueueDeliveryOutcome::Deduped { .. }
            ));
            assert_eq!(
                actor
                    .read_projected_slot_snapshot("w", kind, &logical)
                    .unwrap(),
                receipts[1].1
            );
            actor.shutdown();
        }
    }
}

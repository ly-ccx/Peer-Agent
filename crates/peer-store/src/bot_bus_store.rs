//! Durable local bot outbox. One connection serializes writers with the lease sequence.
use crate::{BoundDirectory, platform};
use peer_protocol::bot_bus::{self as wire, BotBusDeliveryEnvelope};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

pub type Result<T> = std::result::Result<T, BusError>;
const DAY: i64 = 86_400_000;
#[derive(Debug)]
pub enum BusError {
    Storage(rusqlite::Error),
    Io(std::io::Error),
    Rejected(&'static str),
}
impl From<rusqlite::Error> for BusError {
    fn from(value: rusqlite::Error) -> Self {
        Self::Storage(value)
    }
}
impl From<std::io::Error> for BusError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}
impl From<&'static str> for BusError {
    fn from(value: &'static str) -> Self {
        Self::Rejected(value)
    }
}
impl BusError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Rejected(s) => s,
            _ => "BUS_STORAGE_ERROR",
        }
    }
}
impl std::fmt::Display for BusError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Storage(e) => e.fmt(f),
            Self::Io(e) => e.fmt(f),
            Self::Rejected(s) => f.write_str(s),
        }
    }
}
impl std::error::Error for BusError {}

#[derive(Default)]
pub struct CommittedBusChanges {
    pub events: Vec<AuditEvent>,
    pub wakes: Vec<(String, i64)>,
}
/// Monotonic times for writer admission and SQLite COMMIT.
#[derive(Clone, Copy)]
pub struct CommitTiming {
    pub admitted: Instant,
    pub started: Instant,
    pub finished: Instant,
}

pub struct BotBusStore {
    root: BoundDirectory,
    identity: crate::sqlite_file::SqliteFile,
    writer: Arc<Mutex<()>>,
    connection: Mutex<Connection>,
    routing_revision: AtomicU64,
    listener: Option<Box<dyn Fn(CommittedBusChanges, CommitTiming) + Send + Sync>>,
}
pub struct BusTransaction<'a> {
    sql: &'a Transaction<'a>,
    changes: RefCell<CommittedBusChanges>,
    routing_revision: u64,
    routing_changed: Cell<bool>,
    delivery_bytes: RefCell<Vec<u8>>,
}

pub struct OutboxMessage<'a> {
    pub id: &'a str,
    pub issuer: &'a str,
    pub key: &'a str,
    pub correlation: &'a str,
    pub created: i64,
    pub packet: &'a [u8],
}
pub struct OutboxDelivery<'a> {
    pub envelope: &'a BotBusDeliveryEnvelope,
    pub can_wake: bool,
    pub priority: u8,
}

// SQLite arbitrates across processes. Admit one local writer at a time so
// independent hosts in this process cannot exhaust one another's busy timeout.
fn writer_for(file: PathBuf) -> Result<Arc<Mutex<()>>> {
    static WRITERS: LazyLock<Mutex<HashMap<PathBuf, Weak<Mutex<()>>>>> =
        LazyLock::new(Default::default);
    let mut writers = WRITERS.lock().map_err(|_| "BUS_STORAGE_UNAVAILABLE")?;
    if let Some(writer) = writers.get(&file).and_then(Weak::upgrade) {
        return Ok(writer);
    }
    writers.retain(|_, writer| writer.strong_count() > 0);
    let writer = Arc::new(Mutex::new(()));
    writers.insert(file, Arc::downgrade(&writer));
    Ok(writer)
}

impl BotBusStore {
    pub fn open(home: &Path) -> Result<Self> {
        let root = BoundDirectory::open(home)
            .and_then(|dir| dir.child("coordination", true))
            .map_err(|_| BusError::Rejected("BUS_STORAGE_UNAVAILABLE"))?;
        let file = root.path().join("bot-bus.sqlite");
        let writer = writer_for(root.path().canonicalize()?.join("bot-bus.sqlite"))?;
        let guard = writer.lock().map_err(|_| "BUS_STORAGE_UNAVAILABLE")?;
        for suffix in ["", "-wal", "-shm", "-journal"] {
            match fs::symlink_metadata(root.path().join(format!("bot-bus.sqlite{suffix}"))) {
                Ok(meta) if meta.is_file() => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
                _ => return Err("BUS_STORAGE_UNAVAILABLE".into()),
            }
        }
        platform::create_new_private_file(&file)?;
        let identity =
            crate::sqlite_file::SqliteFile::existing(&file).map_err(|_| "BUS_STORAGE_CHANGED")?;
        let mut db = Connection::open_with_flags(
            file,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_NOFOLLOW
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        db.set_prepared_statement_cache_capacity(64);
        db.busy_timeout(Duration::from_secs(5))?;
        // Each standalone host owns a connection. Bound the private page cache
        // independently of retention size and the shared WAL index.
        // WAL NORMAL preserves committed transactions across process crashes.
        // A power loss may roll back transactions since the last checkpoint.
        db.execute_batch(
            "PRAGMA trusted_schema=OFF;
             PRAGMA foreign_keys=ON;
             PRAGMA cache_size=-512;
             PRAGMA auto_vacuum=INCREMENTAL;
             PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             PRAGMA temp_store=MEMORY;
             PRAGMA wal_autocheckpoint=4000;",
        )?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        match tx.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))? {
            0 => tx.execute_batch(include_str!("bot_bus_schema.sql"))?,
            version @ (1 | 2) => {
                if version == 1 {
                    tx.execute_batch(
                        "ALTER TABLE bus_messages ADD COLUMN broadcast_context BLOB
                         CHECK(length(broadcast_context) <= 65536);
                         PRAGMA user_version=2;",
                    )?;
                }
                // The unique (message, recipient) index already covers message
                // lookups and foreign key checks. Avoid writing both indexes.
                tx.execute_batch(
                    "CREATE INDEX IF NOT EXISTS delivery_wake_ready ON bus_deliveries(recipient,ready)
                     WHERE state='pending' AND can_wake=1;
                     CREATE INDEX IF NOT EXISTS audit_bot_at ON bus_audit_log(bot,at DESC,seq DESC);
                     CREATE INDEX IF NOT EXISTS message_bot_at ON bus_messages(issuer,created DESC);
                     CREATE INDEX IF NOT EXISTS delivery_recipient ON bus_deliveries(recipient,message);
                     DROP INDEX IF EXISTS delivery_ready;
                     DROP INDEX IF EXISTS delivery_message;",
                )?;
                let has_inbox_range: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM pragma_index_info('delivery_inbox')
                     WHERE seqno=1 AND name='expires')",
                    [],
                    |row| row.get(0),
                )?;
                if !has_inbox_range {
                    // Query one timestamp range over live deliveries rather
                    // than opening a separate index range for each live state.
                    tx.execute_batch(
                        "DROP INDEX IF EXISTS delivery_inbox;
                         CREATE INDEX delivery_inbox ON bus_deliveries(recipient,expires,state)
                         WHERE state IN ('pending','delivering','awaiting_async_reply');",
                    )?;
                }
                let has_merge_prefix: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM pragma_index_info('delivery_merge')
                     WHERE seqno=0 AND name='topic')",
                    [],
                    |row| row.get(0),
                )?;
                if !has_merge_prefix {
                    // Pending deliveries are the only merge candidates. Lead
                    // with the topic and correlation shared by the whole fanout.
                    tx.execute_batch(
                        "DROP INDEX IF EXISTS delivery_merge;
                         CREATE INDEX delivery_merge ON bus_deliveries(topic,correlation,recipient,ready)
                         WHERE state='pending';",
                    )?;
                }
            }
            _ => return Err("BUS_SCHEMA_UNSUPPORTED".into()),
        }
        root.check_current().map_err(|_| "BUS_STORAGE_CHANGED")?;
        identity
            .check_current()
            .map_err(|_| "BUS_STORAGE_CHANGED")?;
        tx.commit()?;
        drop(guard);
        Ok(Self {
            writer,
            root,
            identity,
            connection: Mutex::new(db),
            routing_revision: AtomicU64::new(0),
            listener: None,
        })
    }
    pub fn data_version(&self) -> Result<u64> {
        let conn = self
            .connection
            .lock()
            .map_err(|_| "BUS_STORAGE_UNAVAILABLE")?;
        Ok(conn.pragma_query_value(None, "data_version", |r| r.get(0))?)
    }
    pub fn on_commit(
        &mut self,
        listener: impl Fn(CommittedBusChanges, CommitTiming) + Send + Sync + 'static,
    ) {
        self.listener = Some(Box::new(listener));
    }
    pub fn transaction<T>(&self, f: impl FnOnce(&BusTransaction<'_>) -> Result<T>) -> Result<T> {
        let guard = self.writer.lock().map_err(|_| "BUS_STORAGE_UNAVAILABLE")?;
        let mut db = self
            .connection
            .lock()
            .map_err(|_| "BUS_STORAGE_UNAVAILABLE")?;
        let (value, changes, timing) = self.run_transaction(&mut db, f)?;
        drop(db);
        drop(guard);
        if let Some(listener) = &self.listener {
            listener(changes, timing);
        }
        Ok(value)
    }
    fn try_transaction<T>(&self, f: impl FnOnce(&BusTransaction<'_>) -> Result<T>) -> Result<T> {
        let guard = self.writer.try_lock().map_err(|_| "LEASE_STORAGE_BUSY")?;
        let mut db = self
            .connection
            .try_lock()
            .map_err(|_| "LEASE_STORAGE_BUSY")?;
        db.busy_timeout(Duration::ZERO)?;
        let result = self.run_transaction(&mut db, f);
        let restore = db.busy_timeout(Duration::from_secs(5));
        let (value, changes, timing) = result?;
        restore?;
        drop(db);
        drop(guard);
        if let Some(listener) = &self.listener {
            listener(changes, timing);
        }
        Ok(value)
    }

    fn run_transaction<T>(
        &self,
        db: &mut Connection,
        f: impl FnOnce(&BusTransaction<'_>) -> Result<T>,
    ) -> Result<(T, CommittedBusChanges, CommitTiming)> {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let admitted = Instant::now();
        let batch = BusTransaction {
            sql: &tx,
            changes: Default::default(),
            routing_revision: self.routing_revision.load(Ordering::Relaxed),
            routing_changed: Cell::new(false),
            delivery_bytes: RefCell::default(),
        };
        let value = f(&batch)?;
        let changes = batch.changes.into_inner();
        let routing_changed = batch.routing_changed.get();
        self.root
            .check_current()
            .map_err(|_| "BUS_STORAGE_CHANGED")?;
        self.identity
            .check_current()
            .map_err(|_| "BUS_STORAGE_CHANGED")?;
        let started = Instant::now();
        tx.commit()?;
        let timing = CommitTiming {
            admitted,
            started,
            finished: Instant::now(),
        };
        if routing_changed {
            self.routing_revision.fetch_add(1, Ordering::Relaxed);
        }
        Ok((value, changes, timing))
    }

    pub fn prune(&self, now: i64) -> Result<()> {
        let cutoff = now.saturating_sub(7 * DAY);
        self.transaction(|tx|{
            tx.sql.execute("DELETE FROM bus_deliveries WHERE state IN ('completed','dead_letter','expired') AND expires<?1",[cutoff])?;
            tx.sql.execute("DELETE FROM bus_messages WHERE created<?1 AND NOT EXISTS(SELECT 1 FROM bus_deliveries WHERE message=bus_messages.id)",[cutoff])?;
            tx.sql.execute("DELETE FROM host_leases WHERE state NOT IN ('draining','active') AND expires<?1",[cutoff])?;
            tx.sql.execute("DELETE FROM bus_audit_log WHERE at<?1",[cutoff])?;
            Ok(())
        })?;
        let _guard = self.writer.lock().map_err(|_| "BUS_STORAGE_UNAVAILABLE")?;
        let db = self
            .connection
            .lock()
            .map_err(|_| "BUS_STORAGE_UNAVAILABLE")?;
        // Release scan pages after the six-hour retention pass so an idle host
        // does not keep memory populated solely by maintenance.
        db.execute_batch(
            "PRAGMA incremental_vacuum; PRAGMA wal_checkpoint(PASSIVE); PRAGMA shrink_memory;",
        )?;
        Ok(())
    }
}
impl BusTransaction<'_> {
    /// Compare revisions on the same connection inside its IMMEDIATE transaction.
    /// SQLite tracks commits by other connections. The local revision tracks
    /// committed worker and mute changes made on this connection.
    pub fn routing_revision(&self) -> Result<(u64, u64)> {
        if self.routing_changed.get() {
            return Err("BUS_ROUTING_ALREADY_CHANGED".into());
        }
        let external = self.query_row("PRAGMA data_version", [], |r| r.get(0))?;
        Ok((external, self.routing_revision))
    }

    fn query_row<T>(
        &self,
        sql: &str,
        params: impl rusqlite::Params,
        read: impl FnOnce(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> rusqlite::Result<T> {
        self.sql.prepare_cached(sql)?.query_row(params, read)
    }
    fn execute(&self, sql: &str, params: impl rusqlite::Params) -> rusqlite::Result<usize> {
        self.sql.prepare_cached(sql)?.execute(params)
    }
    pub fn replay(&self, issuer: &str, key: &str, now: i64) -> Result<Option<String>> {
        Ok(self.query_row("SELECT id FROM bus_messages WHERE issuer=?1 AND idempotency_key=?2 AND created>?3 ORDER BY created DESC LIMIT 1",params![issuer,key,now.saturating_sub(DAY)],|row|row.get(0)).optional()?)
    }
    pub fn insert_message(&self, m: OutboxMessage<'_>) -> Result<()> {
        if m.packet.len() > wire::PACKET_BYTES {
            return Err(wire::TOO_LARGE.into());
        }
        self.execute("INSERT INTO bus_messages(id,issuer,idempotency_key,correlation,created,packet) VALUES(?1,?2,?3,?4,?5,?6)",params![m.id,m.issuer,m.key,m.correlation,m.created,m.packet])?;
        Ok(())
    }
    pub fn audit(&self, now: i64, kind: &str, subject: &str, bot: &str) -> Result<u64> {
        let seq = self.query_row(
            "INSERT INTO bus_audit_log(at,kind,subject,bot) VALUES(?1,?2,?3,?4) RETURNING seq",
            params![now, kind, subject, bot],
            |row| row.get(0),
        )?;
        self.changes.borrow_mut().events.push(AuditEvent {
            seq,
            at: now,
            kind: kind.into(),
            subject: subject.into(),
            bot: bot.into(),
        });
        Ok(seq)
    }
    pub fn deliver(&self, message: &str, delivery: OutboxDelivery<'_>) -> Result<()> {
        let env = delivery.envelope;
        let now = env.received_at_ms;
        let topic = env.topic.as_ref().map(wire::BroadcastTopic::as_str);
        let mut bytes = self.delivery_bytes.borrow_mut();
        encode_delivery(env, &mut bytes)?;
        let recipient = &env.recipient_bot_id;
        let inserted = self.execute(
            "INSERT INTO bus_deliveries(id,message,recipient,topic,correlation,state,can_wake,priority,ready,expires,deadline,attempt,coalesced,envelope)
             SELECT ?1,?2,?3,?4,?5,'pending',?6,?7,?8,?9,?10,?11,?12,?13
             WHERE NOT EXISTS(SELECT 1 FROM bus_deliveries INDEXED BY delivery_inbox WHERE recipient=?3 AND expires>?14
                 AND state IN ('pending','delivering','awaiting_async_reply') LIMIT 1 OFFSET 63)",
            params![env.delivery_id,message,recipient,topic,env.correlation_id,delivery.can_wake,delivery.priority,now,env.expires_at_ms,env.reply_contract.reply_deadline_ms,env.attempt,env.coalesced_count,bytes.as_slice(),now],
        )?;
        if inserted == 0 {
            return Err("BUS_INBOX_FULL".into());
        }
        if delivery.can_wake {
            self.changes
                .borrow_mut()
                .wakes
                .push((recipient.clone(), now));
        }
        Ok(())
    }
    pub fn claim(&self, recipient: &str, now: i64) -> Result<Vec<BotBusDeliveryEnvelope>> {
        let mut query=self.sql.prepare_cached("SELECT d.id,d.envelope,d.attempt,d.message,d.coalesced FROM bus_deliveries d INDEXED BY delivery_wake_ready JOIN bus_messages m ON m.id=d.message WHERE d.recipient=?1 AND d.state='pending' AND d.can_wake=1 AND NOT EXISTS(SELECT 1 FROM bus_mutes WHERE bot IN ('*',d.recipient,m.issuer)) AND ready<=?2 AND expires>?2 AND (deadline IS NULL OR deadline>?2) ORDER BY priority DESC,ready,d.id LIMIT 4")?;
        let rows = query.query_map(params![recipient, now], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Vec<u8>>(1)?,
                r.get::<_, u8>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, u32>(4)?,
            ))
        })?;
        let mut result = Vec::new();
        for row in rows {
            let (id, packet, attempt, message, coalesced) = row?;
            let mut env =
                self.decode_delivery_packet(&message, &id, recipient, coalesced, &packet)?;
            env.attempt = attempt;
            self.execute(
                "UPDATE bus_deliveries SET state='delivering' WHERE id=?1",
                [id],
            )?;
            result.push(env);
        }
        Ok(result)
    }
}

fn encode_delivery(envelope: &BotBusDeliveryEnvelope, bytes: &mut Vec<u8>) -> Result<()> {
    bytes.clear();
    bytes.reserve(1024);
    serde_json::to_writer(&mut *bytes, envelope).map_err(|_| wire::INVALID)?;
    if bytes.len() > wire::PACKET_BYTES {
        return Err(wire::TOO_LARGE.into());
    }
    Ok(())
}

mod window;
pub use window::BotBusWindowEvent;
mod broadcast;
mod desktop_foreground;
mod leases;
mod lifecycle;
mod packets;
pub use broadcast::BroadcastRecipient;
pub use leases::{LeaseChange, LeaseRequest, StoredLease, WorkerRegistration};
pub use lifecycle::{AuditEvent, DeliveryAction};

#[cfg(test)]
mod wal_tests {
    use super::*;

    #[test]
    fn bot_bus_configures_wal_on_each_connection() {
        let home = tempfile::tempdir().unwrap();
        let first = BotBusStore::open(home.path()).unwrap();
        let second = BotBusStore::open(home.path()).unwrap();
        for store in [&first, &second] {
            let connection = store.connection.lock().unwrap();
            let journal: String = connection
                .pragma_query_value(None, "journal_mode", |row| row.get(0))
                .unwrap();
            let sync: u8 = connection
                .pragma_query_value(None, "synchronous", |row| row.get(0))
                .unwrap();
            let temp_store: u8 = connection
                .pragma_query_value(None, "temp_store", |row| row.get(0))
                .unwrap();
            let checkpoint_pages: u64 = connection
                .pragma_query_value(None, "wal_autocheckpoint", |row| row.get(0))
                .unwrap();
            assert_eq!(journal, "wal");
            assert_eq!(sync, 1);
            assert_eq!(temp_store, 2);
            assert_eq!(checkpoint_pages, 4000);
        }
    }

    #[test]
    fn bot_bus_existing_schema_gets_covering_inbox_index() {
        let home = tempfile::tempdir().unwrap();
        let store = BotBusStore::open(home.path()).unwrap();
        store
            .connection
            .lock()
            .unwrap()
            .execute_batch(
                "DROP INDEX delivery_inbox;
                 CREATE INDEX delivery_inbox ON bus_deliveries(recipient,state,expires);",
            )
            .unwrap();
        drop(store);

        let store = BotBusStore::open(home.path()).unwrap();
        let connection = store.connection.lock().unwrap();
        let plan: String = connection
            .query_row(
                "EXPLAIN QUERY PLAN SELECT 1 FROM bus_deliveries
                 WHERE recipient=?1 AND expires>?2
                   AND state IN ('pending','delivering','awaiting_async_reply') LIMIT 1 OFFSET 63",
                params!["bot", 0],
                |row| row.get(3),
            )
            .unwrap();
        assert!(
            plan.contains("USING COVERING INDEX delivery_inbox"),
            "{plan}"
        );
        assert!(plan.contains("(recipient=? AND expires>?)"), "{plan}");
    }

    #[test]
    fn bot_bus_existing_schema_drops_redundant_delivery_message_index() {
        let home = tempfile::tempdir().unwrap();
        let store = BotBusStore::open(home.path()).unwrap();
        store
            .connection
            .lock()
            .unwrap()
            .execute_batch("CREATE INDEX delivery_message ON bus_deliveries(message)")
            .unwrap();
        drop(store);

        let store = BotBusStore::open(home.path()).unwrap();
        let connection = store.connection.lock().unwrap();
        let has_redundant_index: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='delivery_message')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!has_redundant_index);
        let plan: String = connection
            .query_row(
                "EXPLAIN QUERY PLAN SELECT 1 FROM bus_deliveries WHERE message=?1",
                ["message"],
                |row| row.get(3),
            )
            .unwrap();
        assert!(
            plan.contains("USING COVERING INDEX") && plan.contains("(message=?)"),
            "{plan}"
        );
    }

    #[test]
    fn bot_bus_existing_schema_updates_wake_and_merge_indexes() {
        let home = tempfile::tempdir().unwrap();
        let store = BotBusStore::open(home.path()).unwrap();
        store
            .connection
            .lock()
            .unwrap()
            .execute_batch(
                "DROP INDEX delivery_wake_ready;
                 CREATE INDEX delivery_ready ON bus_deliveries(recipient,state,can_wake,ready);
                 DROP INDEX delivery_merge;
                 CREATE INDEX delivery_merge ON bus_deliveries(recipient,topic,correlation,state,ready);
                 INSERT INTO bus_messages(id,issuer,idempotency_key,correlation,created,packet)
                 VALUES('message','sender','key','correlation',1,X'');
                 INSERT INTO bus_deliveries(id,message,recipient,topic,correlation,state,can_wake,
                     priority,ready,expires,attempt,coalesced,envelope)
                 VALUES('wake','message','bot','host.gpu.exclusive','correlation','pending',1,1,2,10,1,1,X''),
                       ('passive','message','other','host.gpu.exclusive','correlation','pending',0,1,2,10,1,1,X'');",
            )
            .unwrap();
        drop(store);

        let store = BotBusStore::open(home.path()).unwrap();
        assert_eq!(store.transaction(|tx| tx.ready(3)).unwrap(), ["bot"]);
        let connection = store.connection.lock().unwrap();
        let preserved: u32 = connection.query_row(
            "SELECT count(*) FROM bus_deliveries WHERE state='pending' AND correlation='correlation'",
            [], |row| row.get(0),
        ).unwrap();
        assert_eq!(preserved, 2);
        let old_index: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='delivery_ready')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!old_index);
        for (can_wake, expected) in [(1, "delivery_wake_ready"), (0, "delivery_inbox")] {
            let plan: String = connection.query_row(
                &format!("EXPLAIN QUERY PLAN SELECT envelope FROM bus_deliveries INDEXED BY {expected}
                 WHERE recipient=?1 AND state='pending' AND can_wake={can_wake} AND ready<=?2 AND expires>?2
                 AND state IN ('pending','delivering','awaiting_async_reply')"),
                params!["bot", 0], |row| row.get(3),
            ).unwrap();
            assert!(
                plan.contains(&format!("INDEX {expected} (recipient=? AND")),
                "{plan}"
            );
        }
        let merge_plan: String = connection
            .query_row(
                "EXPLAIN QUERY PLAN SELECT 1 FROM bus_deliveries INDEXED BY delivery_merge
                 WHERE topic=?1 AND correlation=?2 AND state='pending'",
                ["host.gpu.exclusive", "correlation"],
                |row| row.get(3),
            )
            .unwrap();
        assert!(
            merge_plan.contains("INDEX delivery_merge (topic=? AND correlation=?)"),
            "{merge_plan}"
        );
    }
}

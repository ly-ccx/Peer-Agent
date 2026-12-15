//! One row per delivery. Audit subjects alone omit passive mail and replies.
use super::*;
#[derive(Debug)]
pub struct BotBusWindowEvent {
    pub direction: &'static str,
    pub peer_bot_id: String,
    pub message_id: String,
    pub delivery_id: String,
    pub subject: String,
    pub preview: String,
    pub mail_kind: String,
    pub correlation_id: String,
    pub delivery_state: String,
    pub at_ms: i64,
    pub seq: u64,
}
const MAIL: &str =
    "SELECT m.issuer,d.recipient,m.id,d.id,d.envelope,m.correlation,d.state,m.created,d.rowid,m.packet
 FROM bus_messages m JOIN bus_deliveries d ON d.message=m.id
 WHERE (m.issuer=?1 OR d.recipient=?1) AND m.issuer<>d.recipient";
fn event(r: &rusqlite::Row<'_>, bot: &str) -> rusqlite::Result<BotBusWindowEvent> {
    let issuer: String = r.get(0)?;
    let outbound = issuer == bot;
    // Compact fan-out stores only a recipient snapshot in d.envelope.
    let envelope: Vec<u8> = r.get(4)?;
    let compact = envelope.first() == Some(&packets::BROADCAST_DELTA);
    let bytes = if compact {
        packets::unpack_message_packet(r.get(9)?).map_err(|_| rusqlite::Error::InvalidQuery)?
    } else {
        envelope
    };
    let e: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| rusqlite::Error::InvalidQuery)?;
    Ok(BotBusWindowEvent {
        direction: if outbound { "outbound" } else { "inbound" },
        peer_bot_id: if outbound { r.get(1)? } else { issuer },
        message_id: r.get(2)?,
        delivery_id: r.get(3)?,
        subject: e["title"].as_str().unwrap_or_default().into(),
        preview: e["summary"].as_str().unwrap_or_default().into(),
        mail_kind: if compact || e["envelopeKind"] == "broadcast" {
            "broadcast"
        } else {
            e["mailKind"].as_str().unwrap_or_default()
        }
        .into(),
        correlation_id: r.get(5)?,
        delivery_state: r.get(6)?,
        at_ms: r.get(7)?,
        seq: r.get(8)?,
    })
}
const LEASES: &str = "SELECT a.seq,a.at,a.kind,coalesce(l.run,a.subject) FROM bus_audit_log a LEFT JOIN host_leases l ON l.id=a.subject AND l.holder=a.bot WHERE a.bot=?1 AND a.at>=?2 AND a.at<?3 AND a.kind LIKE 'lease_%' ORDER BY a.at DESC,a.seq DESC LIMIT ?4";
impl BotBusStore {
    pub fn open_reader(home: &Path) -> Result<Option<Self>> {
        if !home.join("coordination/bot-bus.sqlite").try_exists()? {
            return Ok(None);
        }
        let root = BoundDirectory::open(home)
            .and_then(|dir| dir.child("coordination", false))
            .map_err(|_| "BUS_STORAGE_UNAVAILABLE")?;
        let file = root.path().join("bot-bus.sqlite");
        let identity =
            crate::sqlite_file::SqliteFile::existing(&file).map_err(|_| "BUS_STORAGE_CHANGED")?;
        let writer = writer_for(file.clone())?;
        let db = Connection::open_with_flags(
            file,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.busy_timeout(Duration::from_millis(40))?;
        db.execute_batch("PRAGMA trusted_schema=OFF;")?;
        identity
            .check_current()
            .map_err(|_| "BUS_STORAGE_CHANGED")?;
        Ok(Some(Self {
            root,
            identity,
            writer,
            connection: Mutex::new(db),
            routing_revision: AtomicU64::new(0),
            listener: None,
        }))
    }
    pub fn list_bot_window_events(
        &self,
        bot: &str,
        start: i64,
        end: i64,
        limit: usize,
    ) -> Result<Vec<BotBusWindowEvent>> {
        let db = self
            .connection
            .lock()
            .map_err(|_| "BUS_STORAGE_UNAVAILABLE")?;
        let mut q=db.prepare(&format!("{MAIL} AND m.created>=?2 AND m.created<?3 ORDER BY m.created DESC,d.rowid DESC LIMIT ?4"))?;
        Ok(
            q.query_map(params![bot, start, end, limit], |r| event(r, bot))?
                .collect::<rusqlite::Result<_>>()?,
        )
    }
    pub fn bot_mail_detail(
        &self,
        bot: &str,
        id: &str,
        delivery: Option<&str>,
    ) -> Result<Option<BotBusWindowEvent>> {
        let db = self
            .connection
            .lock()
            .map_err(|_| "BUS_STORAGE_UNAVAILABLE")?;
        Ok(db
            .query_row(
                &format!("{MAIL} AND m.id=?2 AND (?3 IS NULL OR d.id=?3) ORDER BY d.id LIMIT 1"),
                params![bot, id, delivery],
                |r| event(r, bot),
            )
            .optional()?)
    }
    pub fn lease_window(
        &self,
        bot: &str,
        start: i64,
        end: i64,
        limit: usize,
    ) -> Result<Vec<(u64, i64, String, String)>> {
        let db = self
            .connection
            .lock()
            .map_err(|_| "BUS_STORAGE_UNAVAILABLE")?;
        let mut q = db.prepare(LEASES)?;
        Ok(q.query_map(params![bot, start, end, limit], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?
        .collect::<rusqlite::Result<_>>()?)
    }
}
#[test]
fn scoped_index_and_window() {
    let home = tempfile::tempdir().unwrap();
    let store = BotBusStore::open(home.path()).unwrap();
    let db = store.connection.lock().unwrap();
    let plan: String = db
        .query_row(
            &format!("EXPLAIN QUERY PLAN {LEASES}"),
            params!["a", 1, 2, 3],
            |r| r.get(3),
        )
        .unwrap();
    assert!(
        plan.contains("SEARCH") && plan.contains("audit_bot_at"),
        "{plan}"
    );
    db.execute_batch("INSERT INTO bus_messages VALUES('m','a','k','c',1,x'00',NULL);
 INSERT INTO bus_deliveries VALUES('d','m','b',NULL,'c','completed',0,1,1,2,NULL,1,1,x'7b7d',NULL,NULL);").unwrap();
    drop(db);
    assert_eq!(
        store.list_bot_window_events("a", 1, 2, 1).unwrap()[0].direction,
        "outbound"
    );
    assert_eq!(
        store.list_bot_window_events("b", 1, 2, 1).unwrap()[0].direction,
        "inbound"
    );
    assert!(
        store
            .list_bot_window_events("b", 0, 1, 1)
            .unwrap()
            .is_empty()
    );
    assert!(store.bot_mail_detail("c", "m", None).unwrap().is_none());
}

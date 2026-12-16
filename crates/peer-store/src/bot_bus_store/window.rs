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
    "SELECT m.issuer,d.recipient,m.id,d.id,d.envelope,m.correlation,d.state,m.created,d.rowid AS d_rowid,m.packet
     FROM bus_messages m JOIN bus_deliveries d ON d.message=m.id";

fn mail_window_sql() -> String {
    // Excluding self-mail makes the two indexed branches disjoint.
    format!(
        "{MAIL} WHERE m.issuer=?1 AND m.created>=?2 AND m.created<?3 AND m.issuer<>d.recipient
         UNION ALL
         {MAIL} WHERE d.recipient=?1 AND m.created>=?2 AND m.created<?3 AND m.issuer<>d.recipient
         ORDER BY created DESC, d_rowid DESC LIMIT ?4"
    )
}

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
        let mut q = db.prepare(&mail_window_sql())?;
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
                &format!(
                    "{MAIL} WHERE (m.issuer=?1 OR d.recipient=?1) AND m.issuer<>d.recipient
                     AND ((?3 IS NULL AND (m.id=?2 OR d.id=?2))
                       OR (?3 IS NOT NULL AND m.id=?2 AND d.id=?3))
                     ORDER BY d.id LIMIT 1"
                ),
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
    let plan = db
        .prepare(&format!("EXPLAIN QUERY PLAN {}", mail_window_sql()))
        .unwrap()
        .query_map(params!["a", 1, 2, 3], |r| r.get::<_, String>(3))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    for (table, index) in [("m", "message_bot_at"), ("d", "delivery_recipient")] {
        assert!(
            plan.iter()
                .any(|line| line.starts_with(&format!("SEARCH {table} ")) && line.contains(index)),
            "{plan:?}"
        );
    }
    assert!(
        !plan.iter().any(|line| line.starts_with("SCAN ")),
        "{plan:?}"
    );
    insert_mail(&db);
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

#[cfg(test)]
fn insert_mail(db: &Connection) {
    db.execute_batch("INSERT INTO bus_messages VALUES('m','a','k','c',1,x'00',NULL);
 INSERT INTO bus_deliveries VALUES('d','m','b',NULL,'c','completed',0,1,1,2,NULL,1,1,x'7b7d',NULL,NULL);").unwrap();
}

#[test]
fn mail_detail_accepts_delivery_id_only_for_participants() {
    let home = tempfile::tempdir().unwrap();
    let store = BotBusStore::open(home.path()).unwrap();
    insert_mail(&store.connection.lock().unwrap());
    for bot in ["a", "b"] {
        let mail = store.bot_mail_detail(bot, "d", None).unwrap().unwrap();
        assert_eq!(mail.message_id, "m");
        assert_eq!(mail.delivery_id, "d");
        assert!(
            store
                .bot_mail_detail(bot, "m", Some("d"))
                .unwrap()
                .is_some()
        );
        assert!(
            store
                .bot_mail_detail(bot, "d", Some("d"))
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .bot_mail_detail(bot, "m", Some("other"))
                .unwrap()
                .is_none()
        );
    }
    assert!(store.bot_mail_detail("c", "d", None).unwrap().is_none());
    assert!(
        store
            .bot_mail_detail("c", "m", Some("d"))
            .unwrap()
            .is_none()
    );
}

impl BotBusStore {
    /// Verify the complete recipient batch while the isolated delivery still owns it.
    pub(crate) fn owns_delivery_batch(
        &self,
        recipient: &str,
        child: &str,
        ids: &[String],
    ) -> Result<bool> {
        self.identity
            .check_current()
            .map_err(|_| "BUS_STORAGE_CHANGED")?;
        let db = self
            .connection
            .lock()
            .map_err(|_| "BUS_STORAGE_UNAVAILABLE")?;
        let mut q = db.prepare(
            "SELECT id,recipient,state FROM bus_deliveries WHERE conversation=? ORDER BY id",
        )?;
        let mut rows = q.query([child])?;
        for id in ids {
            let Some(row) = rows.next()? else {
                return Ok(false);
            };
            if row.get::<_, String>(0)? != *id
                || row.get::<_, String>(1)? != recipient
                || row.get::<_, String>(2)? != "delivering"
            {
                return Ok(false);
            }
        }
        Ok(!ids.is_empty() && rows.next()?.is_none())
    }
}

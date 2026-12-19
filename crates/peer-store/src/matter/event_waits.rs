//! ADR 160 D1. Waits, control receipts and both outboxes share the Matter writer.
use super::*;
use serde_json::json;

pub const MIGRATION: Option<(u32, &str)> = Some((6, include_str!("event_waits.sql")));

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventWait {
    pub wait_id: String,
    pub bot_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matter_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    pub kind: String,
    pub once: bool,
    pub filter_json: Value,
    #[serde(skip)]
    pub source_id: String,
    #[serde(skip)]
    pub cursor: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deadline_at: Option<String>,
    #[serde(skip)]
    pub deadline_ms: Option<i64>,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome_json: Option<Value>,
    pub created_at: String,
    pub updated_at: String,
    pub version: u64,
}

fn row(r: &rusqlite::Row<'_>) -> MatterStoreResult<EventWait> {
    Ok(EventWait {
        wait_id: r.get("wait_id")?,
        bot_id: r.get("bot_id")?,
        matter_id: r.get("matter_id")?,
        conversation_id: r.get("conversation_id")?,
        kind: r.get("kind")?,
        once: r.get("once")?,
        filter_json: decode(&r.get::<_, String>("filter_json")?)?,
        source_id: r.get("source_id")?,
        cursor: decode(&r.get::<_, String>("cursor_json")?)?,
        deadline_at: r.get("deadline_at")?,
        deadline_ms: r.get("deadline_at_ms")?,
        status: r.get("status")?,
        outcome_json: r
            .get::<_, Option<String>>("outcome_json")?
            .as_deref()
            .map(decode)
            .transpose()?,
        created_at: r.get("created_at")?,
        updated_at: r.get("updated_at")?,
        version: r.get("version")?,
    })
}

impl MatterRead<'_> {
    pub fn require_waits(&self) -> MatterStoreResult<()> {
        let count: u32 = self.db.query_row(
            "SELECT count(*) FROM main.sqlite_schema WHERE type='table'
             AND name IN ('event_waits','wait_deliveries','bot_wait_outbox')",
            [],
            |r| r.get(0),
        )?;
        if self.version < 6 || count != 3 {
            return Err(MatterStoreError::Schema {
                found: self.version,
                supported: SCHEMA_VERSION,
            });
        }
        Ok(())
    }
    pub fn armed_wait_count(&self, id: &str) -> MatterStoreResult<u64> {
        self.require_waits()?;
        Ok(self.db.query_row(
            "SELECT count(*) FROM event_waits WHERE scope=?1 AND matter_id=?2 AND status='armed'",
            params![self.scope, id],
            |r| r.get(0),
        )?)
    }
    pub fn wait(&self, id: &str) -> MatterStoreResult<EventWait> {
        self.require_waits()?;
        let mut q = self
            .db
            .prepare("SELECT * FROM event_waits WHERE scope=?1 AND wait_id=?2")?;
        row(q
            .query(params![self.scope, id])?
            .next()?
            .ok_or(MatterStoreError::NotFound)?)
    }
    pub fn armed_waits(&self, limit: usize) -> MatterStoreResult<Vec<EventWait>> {
        self.waits(
            None,
            Some("armed"),
            None,
            0,
            limit.min(i64::MAX as usize) as i64,
        )
    }
    pub fn settled_waits_in_window(
        &self,
        start: &str,
        end: &str,
        limit: usize,
    ) -> MatterStoreResult<Vec<EventWait>> {
        self.require_waits()?;
        let mut q=self.db.prepare("SELECT * FROM event_waits WHERE scope=?1 AND status!='armed' AND updated_at>=?2 AND updated_at<?3 ORDER BY updated_at DESC,rowid DESC LIMIT ?4")?;
        let mut rows = q.query(params![self.scope, start, end, limit])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push(row(r)?)
        }
        Ok(out)
    }
    pub fn waits(
        &self,
        matter: Option<&str>,
        status: Option<&str>,
        source: Option<&str>,
        offset: u64,
        limit: i64,
    ) -> MatterStoreResult<Vec<EventWait>> {
        self.require_waits()?;
        // Keep the actual indexed predicates visible to SQLite for startup
        // and source deliveries. Optional values are still bound parameters.
        let mut sql = String::from("SELECT * FROM event_waits WHERE scope=?1");
        if matter.is_some() {
            sql.push_str(" AND matter_id=?2");
        }
        if status.is_some() {
            sql.push_str(" AND status=?3");
        }
        if source.is_some() {
            sql.push_str(" AND source_id=?4");
        }
        sql.push_str(" ORDER BY rowid DESC LIMIT ?5 OFFSET ?6");
        let mut q = self.db.prepare(&sql)?;
        let mut rows = q.query(params![self.scope, matter, status, source, limit, offset])?;
        let mut waits = Vec::new();
        while let Some(r) = rows.next()? {
            waits.push(row(r)?);
        }
        Ok(waits)
    }
    pub fn seen_wait_delivery(
        &self,
        source: &str,
        id: &str,
        digest: &str,
    ) -> MatterStoreResult<bool> {
        self.require_waits()?;
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM wait_deliveries
               WHERE source_id=?1 AND (delivery_id=?2 OR body_digest=?3))",
            params![source, id, digest],
            |r| r.get(0),
        )?)
    }
    pub fn wait_receipt(
        &self,
        principal: &str,
        op: &str,
        hash: &str,
    ) -> MatterStoreResult<Option<Value>> {
        self.require_waits()?;
        let saved: Option<(String, Option<String>)> = self
            .db
            .query_row(
                "SELECT fingerprint, receipt_json FROM control_operations
                WHERE scope=?1 AND principal=?2 AND operation_id=?3",
                params![self.scope, principal, op],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        match saved {
            Some((old, _)) if old != hash => Err(MatterStoreError::OperationConflict),
            Some((_, Some(v))) => {
                let mut receipt: Value = decode(&v)?;
                receipt["replayed"] = true.into();
                Ok(Some(receipt))
            }
            Some(_) => Err(MatterStoreError::Unavailable),
            None => Ok(None),
        }
    }
    pub fn bot_wakes(&self) -> MatterStoreResult<Vec<Value>> {
        self.require_waits()?;
        let mut q = self.db.prepare(
            "SELECT payload_json FROM bot_wait_outbox
             WHERE scope=?1 AND state IN ('pending','dispatched') AND EXISTS(SELECT 1 FROM event_waits w WHERE w.scope=?1 AND w.wait_id=bot_wait_outbox.wait_id AND w.matter_id IS NULL) ORDER BY rowid",
        )?;
        q.query_map([self.scope], |r| r.get::<_, String>(0))?
            .map(|r| decode(&r?))
            .collect()
    }
}

impl MatterWrite<'_> {
    pub fn record_wait_receipt(
        &self,
        principal: &str,
        method: &str,
        hash: &str,
        receipt: &Value,
        now: i64,
    ) -> MatterStoreResult<()> {
        self.db.execute(
            "INSERT INTO control_operations VALUES (?1,?2,?3,?4,?5,'committed',?6,?7,?8)",
            params![
                self.scope,
                principal,
                receipt["operationId"].as_str(),
                method,
                hash,
                receipt["wait"]["waitId"].as_str(),
                encode(receipt)?,
                now
            ],
        )?;
        Ok(())
    }
    pub fn arm_wait(&self, w: &EventWait) -> MatterStoreResult<()> {
        self.require_waits()?;
        if matches!(w.kind.as_str(), "pr" | "workflow_run" | "webhook") {
            let armed: u64 = self.db.query_row(
                "SELECT count(*) FROM event_waits WHERE source_id=?1 AND status='armed'",
                [&w.source_id],
                |r| r.get(0),
            )?;
            if armed >= 64 {
                return Err(MatterStoreError::Unavailable);
            }
        }
        self.db.execute(
            "INSERT INTO event_waits(wait_id,scope,bot_id,matter_id,conversation_id,kind,
              once,filter_json,source_id,cursor_json,deadline_at,deadline_at_ms,
              status,created_at,updated_at,version)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,'armed',?13,?13,1)",
            params![
                w.wait_id,
                self.scope,
                w.bot_id,
                w.matter_id,
                w.conversation_id,
                w.kind,
                w.once,
                encode(&w.filter_json)?,
                w.source_id,
                encode(&w.cursor)?,
                w.deadline_at,
                w.deadline_ms,
                w.created_at
            ],
        )?;
        Ok(())
    }
    pub fn advance_cursor(&self, w: &EventWait) -> MatterStoreResult<()> {
        if self.db.execute(
            "UPDATE event_waits SET cursor_json=?1,filter_json=?2
             WHERE scope=?3 AND wait_id=?4 AND status='armed' AND version=?5",
            params![
                encode(&w.cursor)?,
                encode(&w.filter_json)?,
                self.scope,
                w.wait_id,
                w.version
            ],
        )? != 1
        {
            return Err(MatterStoreError::Unavailable);
        }
        Ok(())
    }
    pub fn finish_wait(&self, w: &EventWait) -> MatterStoreResult<()> {
        if w.status == "armed" || w.version < 2 {
            return Err(MatterStoreError::Invalid);
        }
        if self.db.execute(
            "UPDATE event_waits SET status=?1,outcome_json=?2,updated_at=?3,version=version+1,
                 cursor_json=?4,filter_json=?5
             WHERE scope=?6 AND wait_id=?7 AND status='armed' AND version=?8",
            params![
                w.status,
                encode(&w.outcome_json)?,
                w.updated_at,
                encode(&w.cursor)?,
                encode(&w.filter_json)?,
                self.scope,
                w.wait_id,
                w.version - 1
            ],
        )? != 1
        {
            return Err(MatterStoreError::Unavailable);
        }
        Ok(())
    }
    pub fn cancel_matter_waits(&self, id: &str, at: &str) -> MatterStoreResult<()> {
        self.require_waits()?;
        self.db.execute(
            "UPDATE event_waits SET status='cancelled',version=version+1,updated_at=?3,
                 outcome_json=json_object('reason','matter_closed')
             WHERE scope=?1 AND matter_id=?2 AND status='armed'",
            params![self.scope, id, at],
        )?;
        if self.version == 10 {
            self.db.execute("UPDATE worker_mailbox SET state='cancelled',version=version+1 WHERE matter_id=?2 AND kind='notice' AND state IN ('pending','leased') AND payload_json->>'waitId' IN (SELECT wait_id FROM event_waits WHERE scope=?1 AND matter_id=?2)",params![self.scope,id])?;
            // Preserve the assigned sequence. The appender commits a tombstone instead of a notice.
            super::v10::suppress_wait_notices(self.db, self.scope, id)?;
        }
        Ok(())
    }
    pub fn enqueue_bot_wait(&self, w: &EventWait, payload: &Value) -> MatterStoreResult<()> {
        let event_id = format!("wait-wake-{}", w.wait_id);
        let event = json!({
            "eventId":event_id, "botWaitId":w.wait_id,
            "targetConversationId":w.conversation_id,"workspaceId":self.scope,
            "kind":payload["wakeKind"],"payload":payload
        });
        self.db.execute(
            "INSERT INTO bot_wait_outbox VALUES(?1,?2,?3,?4,'pending',?5)",
            params![
                w.wait_id,
                self.scope,
                w.conversation_id,
                event_id,
                encode(&event)?
            ],
        )?;
        Ok(())
    }
    pub fn mark_bot_wake(&self, event_id: &str, state: &str) -> MatterStoreResult<()> {
        self.db.execute("UPDATE bot_wait_outbox SET state=?3 WHERE scope=?1 AND event_id=?2 AND state IN ('pending','dispatched') AND EXISTS(SELECT 1 FROM event_waits w WHERE w.scope=?1 AND w.wait_id=bot_wait_outbox.wait_id AND w.matter_id IS NULL)",
            params![self.scope,event_id,state])?;
        Ok(())
    }
    pub fn receive_wait_delivery(
        &self,
        source: &str,
        id: &str,
        digest: &str,
        now: i64,
    ) -> MatterStoreResult<bool> {
        Ok(self.db.execute(
            "INSERT INTO wait_deliveries VALUES(?1,?2,?3,?4) ON CONFLICT DO NOTHING",
            params![source, id, digest, now],
        )? == 1)
    }
}

/// The credential never enters a SQL statement. Keep the constant-time verifier
/// beside the existing HMAC dependency.
pub fn verify_signature(key: &[u8], input: &[u8], signature: &[u8]) -> bool {
    use hmac::{Hmac, Mac};
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(key) else {
        return false;
    };
    mac.update(input);
    mac.verify_slice(signature).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn v5() -> (tempfile::TempDir, MatterStore) {
        let home = tempfile::tempdir().unwrap();
        let store = MatterStore::new(home.path());
        fs::create_dir_all(store.path.parent().unwrap()).unwrap();
        let db = Connection::open(&store.path).unwrap();
        for sql in [
            include_str!("schema.sql"),
            include_str!("dossier.sql"),
            include_str!("collaboration_bus.sql"),
            "ALTER TABLE matter_run_leases ADD COLUMN follow_up_epoch INTEGER NOT NULL DEFAULT 0;",
            include_str!("control_ops.sql"),
        ] {
            db.execute_batch(sql).unwrap()
        }
        db.execute_batch("INSERT INTO control_operations VALUES ('ws','user','op','bus.send','digest','unknown','x',NULL,12); PRAGMA user_version=5;").unwrap();
        (home, store)
    }
    #[test]
    fn v5_is_read_only_until_concurrent_migration_preserves_the_unknown_operation() {
        let (_home, store) = v5();
        assert!(matches!(
            store.offline_read("ws", |tx| tx.unwrap().armed_wait_count("m")),
            Err(MatterStoreError::Schema { found: 5, .. })
        ));
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(||store.offline_write("ws",|tx|->MatterStoreResult<()>{
                assert_eq!(tx.armed_wait_count("m")?,0);
                assert_eq!(tx.db.query_row("SELECT state FROM control_operations
                WHERE operation_id='op'",[],|r|r.get::<_,String>(0))?,"unknown");
                assert_eq!(tx.db.query_row("SELECT count(*) FROM pragma_table_list WHERE name IN ('event_waits','wait_deliveries','bot_wait_outbox') AND strict=1",[],|r|r.get::<_,usize>(0))?,3);
                assert_eq!(tx.db.query_row("SELECT count(*) FROM pragma_foreign_key_check",[],|r|r.get::<_,usize>(0))?,0);
                assert_eq!(tx.db.query_row("SELECT count(*) FROM pragma_index_list('event_waits') WHERE name IN ('wait_due','wait_matter','wait_source')",[],|r|r.get::<_,usize>(0))?,3);
                Ok(())
            }).unwrap());
            }
        });
        let db = store.connect(true).unwrap().unwrap();
        db.execute_batch("DROP TABLE wait_deliveries;").unwrap();
        assert!(matches!(
            store.offline_read("ws", |tx| tx.unwrap().armed_wait_count("m")),
            Err(MatterStoreError::Schema { .. })
        ));
        db.pragma_update(None, "user_version", 99).unwrap();
        for write in [false, true] {
            assert!(matches!(
                store.connect(write),
                Err(MatterStoreError::Schema { found: 99, .. })
            ));
        }
    }
    #[test]
    fn v6_ddl_and_delivery_receipts_rollback_before_ack() {
        let (_home, store) = v5();
        let db = Connection::open(&store.path).unwrap();
        db.execute_batch("CREATE TABLE bot_wait_outbox(dummy TEXT)")
            .unwrap();
        assert!(store.connect(true).is_err());
        assert_eq!(check_version(&db).unwrap(), 5);
        assert!(db.prepare("SELECT * FROM event_waits").is_err());
        db.execute_batch("DROP TABLE bot_wait_outbox").unwrap();
        let digest = "a".repeat(64);
        let aborted = store.offline_write("ws", |tx| -> MatterStoreResult<()> {
            assert!(tx.receive_wait_delivery("source", "delivery", &digest, 1)?);
            Err(MatterStoreError::Unavailable)
        });
        assert!(aborted.is_err());
        store
            .offline_write("ws", |tx| -> MatterStoreResult<()> {
                assert!(tx.receive_wait_delivery("source", "delivery", &digest, 1)?);
                assert!(!tx.receive_wait_delivery("source", "delivery", &"b".repeat(64), 2)?);
                assert!(!tx.receive_wait_delivery("source", "replay", &digest, 3)?);
                assert!(tx.receive_wait_delivery("different", "delivery", &digest, 4)?);
                Ok(())
            })
            .unwrap();
    }
}
#[test]
fn quiet_wait_windows_are_scoped_half_open_and_limited() {
    let home = tempfile::tempdir().unwrap();
    let store = super::tests::live(home.path(), &["bot"]);
    store
        .write::<_, MatterStoreError>("bot", |tx| {
            let mut w = EventWait {
                wait_id: "one".into(),
                bot_id: "bot".into(),
                matter_id: None,
                conversation_id: Some("chat".into()),
                kind: "webhook".into(),
                once: true,
                filter_json: json!({}),
                source_id: "src".into(),
                cursor: json!({}),
                deadline_at: None,
                deadline_ms: None,
                status: "armed".into(),
                outcome_json: None,
                created_at: "a".into(),
                updated_at: "b".into(),
                version: 1,
            };
            tx.arm_wait(&w)?;
            w.status = "fired".into();
            w.version = 2;
            tx.finish_wait(&w)?;
            w.wait_id = "two".into();
            tx.arm_wait(&w)?;
            assert_eq!(tx.armed_waits(1)?[0].wait_id, "two");
            assert_eq!(tx.settled_waits_in_window("b", "c", 1)?[0].wait_id, "one");
            assert!(tx.settled_waits_in_window("a", "b", 1)?.is_empty());
            Ok(())
        })
        .unwrap();
    store
        .read::<_, MatterStoreError>("other", |db| {
            assert!(db.unwrap().armed_waits(1)?.is_empty());
            Ok(())
        })
        .unwrap();
}

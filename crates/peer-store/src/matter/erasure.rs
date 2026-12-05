//! Durable erasure phases. Reference tokens survive cleanup; prose and source
//! identifiers do not. A scrubbed row still fences reads until WAL truncation.

use super::*;
use peer_protocol::memory::{MemoryRef, MemoryScopeKey, valid_memory_id};

const ERASED: &str = "[Memory content erased]";

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MatterErasureReceipt {
    pub domain: &'static str,
    pub covered: bool,
    pub affected_count: u64,
}

fn token(scope: &MemoryScopeKey, id: &str) -> Vec<u8> {
    let mut digest = Sha256::new();
    digest.update(b"peer-agent/matter-memory/v1\0");
    digest.update(scope.as_str());
    digest.update(b"\0");
    digest.update(id);
    digest.finalize().to_vec()
}

pub(super) fn check_pending(db: &Connection) -> MatterStoreResult<()> {
    let pending: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM matter_memory_erasures WHERE state<>'settled')",
        [],
        |r| r.get(0),
    )?;
    if pending {
        Err(MatterStoreError::ErasurePending)
    } else {
        Ok(())
    }
}

impl MatterRead<'_> {
    pub fn memory_refs(&self) -> MatterStoreResult<Vec<MemoryRef>> {
        self.read_memory_refs(None)
    }

    pub fn memory_refs_for(&self, matter: &str) -> MatterStoreResult<Vec<MemoryRef>> {
        self.read_memory_refs(Some(matter))
    }

    fn read_memory_refs(&self, matter: Option<&str>) -> MatterStoreResult<Vec<MemoryRef>> {
        let mut query = self.db.prepare(
            "SELECT DISTINCT reference FROM matter_memory_refs r JOIN matters m USING(matter_id)
             WHERE m.scope=?1 AND (?2 IS NULL OR m.matter_id=?2) AND reference IS NOT NULL LIMIT 10001",
        )?;
        let refs: Vec<_> = query
            .query_map(params![self.scope, matter], |row| row.get::<_, String>(0))?
            .map(|row| decode(&row?))
            .collect::<MatterStoreResult<_>>()?;
        if refs.len() > 10000 {
            return Err(MatterStoreError::Unavailable);
        }
        Ok(refs)
    }
}

impl MatterWrite<'_> {
    /// Record host-admitted provenance in the same commit as dependent text.
    pub fn link_memory(&self, matter: &str, references: &[MemoryRef]) -> MatterStoreResult<()> {
        for reference in references {
            let key = token(&reference.scope_key, &reference.id);
            let tombstone: bool = self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM matter_memory_erasures WHERE memory_token=?1)",
                [&key],
                |row| row.get(0),
            )?;
            if tombstone {
                return Err(MatterStoreError::ErasurePending);
            }
            if reference
                .scope_key
                .workspace_id()
                .is_some_and(|scope| scope != self.scope)
            {
                return Err(MatterStoreError::Invalid);
            }
            self.db.execute(
                "INSERT OR IGNORE INTO matter_memory_refs
                 SELECT matter_id,?1,?2 FROM matters WHERE scope=?3 AND matter_id=?4",
                params![key, encode(reference)?, self.scope, matter],
            )?;
        }
        Ok(())
    }
}

impl MatterStore {
    pub fn erase_memory(
        &self,
        scope: &MemoryScopeKey,
        id: &str,
    ) -> MatterStoreResult<MatterErasureReceipt> {
        if !valid_memory_id(id) {
            return Err(MatterStoreError::Invalid);
        }
        let mut connection = self.connect(true)?.ok_or(MatterStoreError::Unavailable)?;
        let key = token(scope, id);
        begin_erasure(&mut connection, &key)?;
        finish_erasures(&mut connection)?;
        let affected_count = connection.query_row(
            "SELECT affected_count FROM matter_memory_erasures WHERE memory_token=?1 AND state='settled'",
            [&key], |row| row.get(0),
        )?;
        Ok(MatterErasureReceipt {
            domain: "matter",
            covered: true,
            affected_count,
        })
    }

    pub fn resume_memory_erasure(&self) -> MatterStoreResult<()> {
        let Some(read) = self.connect(false)? else {
            return Ok(());
        };
        match check_pending(&read) {
            Ok(()) => return Ok(()),
            Err(MatterStoreError::ErasurePending) => {}
            Err(error) => return Err(error),
        }
        drop(read);
        let mut connection = self.connect(true)?.ok_or(MatterStoreError::Unavailable)?;
        finish_erasures(&mut connection)
    }
}

fn begin_erasure(connection: &mut Connection, key: &[u8]) -> MatterStoreResult<()> {
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    check_version(&tx)?;
    tx.execute(
        "INSERT OR IGNORE INTO matter_memory_erasures(memory_token,state) VALUES (?1,'pending')",
        [key],
    )?;
    tx.commit()?;
    Ok(())
}

fn finish_erasures(db: &mut Connection) -> MatterStoreResult<()> {
    loop {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        check_version(&tx)?;
        let pending = {
            let mut query = tx
                .prepare("SELECT memory_token FROM matter_memory_erasures WHERE state='pending'")?;
            query
                .query_map([], |row| row.get::<_, Vec<u8>>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        for key in pending {
            scrub(&tx, &key)?;
        }
        tx.commit()?;
        let (busy, pages, checkpointed): (i64, i64, i64) =
            db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?;
        if busy != 0 || pages != 0 || checkpointed != 0 {
            return Err(MatterStoreError::ErasurePending);
        }
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // A second eraser can publish a pending request while a checkpoint is
        // in progress. Only certify rows from the checkpoint's snapshot.
        let newly_pending: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM matter_memory_erasures WHERE state='pending')",
            [],
            |row| row.get(0),
        )?;
        if !newly_pending {
            tx.execute(
                "UPDATE matter_memory_erasures SET state='settled' WHERE state='scrubbed'",
                [],
            )?;
            tx.commit()?;
            return Ok(());
        }
    }
}

fn scrub(db: &Connection, key: &[u8]) -> MatterStoreResult<()> {
    let mut query = db.prepare(
        "SELECT DISTINCT matter_id FROM matter_memory_refs WHERE memory_token=?1 AND reference IS NOT NULL",
    )?;
    let ids = query
        .query_map([key], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for id in &ids {
        let raw: String = db.query_row(
            "SELECT document FROM matters WHERE matter_id=?1",
            [id],
            |r| r.get(0),
        )?;
        let mut doc: Value = decode(&raw)?;
        scrub_document(&mut doc);
        db.execute(
            "UPDATE matters SET document=?1 WHERE matter_id=?2",
            params![encode(&doc)?, id],
        )?;
        db.execute(
            "UPDATE matter_activities SET body=?1,payload_json=json_object(
            'memoryErased',1,'targetRevision',json_extract(payload_json,'$.targetRevision')
        ) WHERE matter_id=?2",
            params![ERASED, id],
        )?;
        db.execute(
            "UPDATE matter_outbox SET payload_json='{\"memoryErased\":true}',
            state=CASE WHEN state='settled' THEN state ELSE 'unknown' END WHERE matter_id=?1",
            [id],
        )?;
        db.execute(
            "DELETE FROM matter_memory_refs WHERE matter_id=?1 AND memory_token=?2",
            params![id, key],
        )?;
        db.execute(
            "INSERT INTO matter_memory_refs VALUES (?1,?2,NULL)",
            params![id, key],
        )?;
    }
    db.execute(
        "UPDATE matter_memory_erasures SET state='scrubbed',affected_count=?1 WHERE memory_token=?2",
        params![ids.len(), key],
    )?;
    Ok(())
}

fn scrub_document(doc: &mut Value) {
    doc["historyWithheld"] = true.into();
    doc["title"] = ERASED.into();
    doc["goal"] = ERASED.into();
    doc["constraints"] = serde_json::json!([]);
    doc["doneMeans"] = ERASED.into();
    doc["lastDecisionReceipt"] = Value::Null;
    doc["review"] = Value::Null;
    doc["pullRequestLinks"] = serde_json::json!([]);
    doc["needsYouDecision"] = Value::Null;
    doc["needsYou"] = false.into();
    if doc["waiting"].is_object() {
        doc["waiting"]["reason"] = ERASED.into();
    }
    if doc["waiting"]["source"]["kind"] == "user_decision" {
        doc["waiting"] = Value::Null;
        doc["status"] = "pending".into();
    }
    if doc["cancelReason"].is_string() {
        doc["cancelReason"] = ERASED.into();
    }
    redact_delivery(&mut doc["delivery"]);
    if let Some(history) = doc["deliveryHistory"].as_array_mut() {
        for delivery in history {
            redact_delivery(delivery);
        }
    }
    if let Some(revision) = doc["revision"].as_u64() {
        doc["revision"] = (revision + 1).into();
    }
    if let Some(revision) = doc["briefRevision"].as_u64() {
        doc["briefRevision"] = (revision + 1).into();
    }
}

fn redact_delivery(delivery: &mut Value) {
    if delivery.is_object() {
        delivery["summary"] = ERASED.into();
        delivery["artifacts"] = serde_json::json!([]);
        delivery["acceptance"] = Value::Null;
        delivery["review"] = Value::Null;
        delivery["evidenceRefs"] = serde_json::json!([]);
        delivery["deliverables"] = serde_json::json!([]);
        delivery["fileSnapshots"] = serde_json::json!([]);
        delivery["diffArtifact"] = Value::Null;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peer_protocol::memory::MemoryRevision;
    use serde_json::json;

    #[test]
    fn durable_pending_erasure_is_resumed_and_wal_has_no_old_bytes() {
        let home = tempfile::tempdir().unwrap();
        let store = MatterStore::new(home.path());
        let scope = MemoryScopeKey::project("test").unwrap();
        let reference = MemoryRef {
            scope_key: scope.clone(),
            id: "topic-1".into(),
            revision: MemoryRevision::from_bytes(b"v1"),
        };
        let marker = "private-matter-derived-text-928";
        store
            .write("test", |tx| -> MatterStoreResult<()> {
                tx.create("matter", super::super::tests::document(marker))?;
                tx.link_memory("matter", std::slice::from_ref(&reference))?;
                tx.activity(
                    "matter",
                    &mut Activity {
                        activity_id: "activity".into(),
                        seq: 0,
                        kind: "comment".into(),
                        actor_kind: "main_bot".into(),
                        body: marker.into(),
                        payload: json!({"content":marker,"memoryRefs":[reference]}),
                        operation_id: "op".into(),
                        created_at: "date".into(),
                    },
                )?;
                tx.enqueue(
                    "matter",
                    "activity",
                    "wake_matter_thread",
                    &json!({"content":marker}),
                )?;
                Ok(())
            })
            .unwrap();
        let mut db = store.connect(true).unwrap().unwrap();
        begin_erasure(&mut db, &token(&scope, &reference.id)).unwrap();
        drop(db);
        assert!(matches!(
            store.read("test", |_| Ok::<_, MatterStoreError>(())),
            Err(MatterStoreError::ErasurePending)
        ));
        store.resume_memory_erasure().unwrap();
        let receipt = store.erase_memory(&scope, &reference.id).unwrap();
        assert!(receipt.covered);
        assert_eq!(receipt.domain, "matter");
        assert_eq!(receipt.affected_count, 1);
        store
            .read("test", |read| -> MatterStoreResult<()> {
                let reader = read.unwrap();
                assert!(!reader.get("matter")?.to_string().contains(marker));
                assert!(reader.memory_refs()?.is_empty());
                assert!(!reader.activities("matter", 0, 10)?[0].body.contains(marker));
                assert_eq!(reader.outbox(10)?[0].state, "unknown");
                assert!(!reader.outbox(10)?[0].payload.to_string().contains(marker));
                Ok(())
            })
            .unwrap();
        let original = reference.clone();
        assert!(matches!(
            store.write("test", |tx| tx.link_memory("matter", &[original])),
            Err(MatterStoreError::ErasurePending)
        ));
        for suffix in ["", "-wal", "-shm"] {
            let file = home.path().join(format!("{MATTER_DATABASE}{suffix}"));
            if let Ok(bytes) = std::fs::read(file) {
                assert!(
                    !bytes
                        .windows(marker.len())
                        .any(|window| window == marker.as_bytes())
                );
            }
        }
    }
}

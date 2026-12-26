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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<&'static str>,
}

// Shared snapshots are content addressed. Only offline erasure may replace
// them and clear this durable, non-identifying rollback and read barrier.
const BARRIER: &str = "archive-erasure.required";
pub(super) fn archive_blocked(root: &Path) -> bool {
    !matches!(fs::symlink_metadata(root.join(BARRIER)), Err(e) if e.kind()==std::io::ErrorKind::NotFound)
}
// The mixed source chain remains immutable during an online purge. If a
// referenced Matter shares a workspace with historical segments, absence of
// its token cannot be certified without an authorized offline reconstruction.
fn shared_chain(
    connection: &Connection,
    root: &Path,
    key: Option<&[u8]>,
) -> MatterStoreResult<bool> {
    let mut q=connection.prepare("SELECT DISTINCT m.scope FROM matter_memory_refs r JOIN matters m USING(matter_id)
        WHERE r.memory_token=?1 OR EXISTS(SELECT 1 FROM matter_memory_erasures e WHERE e.memory_token=r.memory_token AND e.state!='settled')")?;
    for workspace in q.query_map([key], |r| r.get::<_, String>(0))? {
        let w = workspace?;
        if !crate::valid_id(&w, true) {
            return Ok(true);
        }
        let dir = root.join(w);
        if fs::symlink_metadata(&dir).is_ok_and(|m| m.is_symlink()) {
            return Ok(true);
        }
        for name in [
            "coordination-v2/baseline.jsonl",
            "coordination-v2/segments",
            "coordination-v2/blobs",
            "coordination.jsonl",
        ] {
            let path = dir.join(name);
            match fs::symlink_metadata(&path) {
                Ok(m) if m.is_file() && m.len() == 0 => (),
                Ok(m) if m.is_dir() && fs::read_dir(path).is_ok_and(|mut d| d.next().is_none()) => {
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                _ => return Ok(true),
            }
        }
    }
    Ok(false)
}
fn protect_copies(connection: &Connection, key: Option<&[u8]>) -> MatterStoreResult<()> {
    let root = connection
        .path()
        .and_then(|p| Path::new(p).parent())
        .ok_or(MatterStoreError::Unavailable)?;
    let possible=fs::read_dir(root).map_or(true,|mut entries|entries.any(|e|e.map_or(true,|e|e.file_name().to_string_lossy().starts_with("private-result-")))) || connection.prepare("SELECT 1 FROM foreground_artifacts")?.exists([])? || shared_chain(connection,root,key)? || ["v9.backup","legacy_archive","cutover-manifest.json"].iter().any(|name|
        !matches!(fs::symlink_metadata(root.join(name)),Err(e) if e.kind()==std::io::ErrorKind::NotFound))
        || connection.prepare("SELECT 1 FROM conversation_segments WHERE state<>'active' OR legacy_conversation_id IS NOT NULL UNION ALL SELECT 1 FROM legacy_map WHERE kind IN ('message','source','matter') UNION ALL SELECT 1 FROM bus_quiet_sources UNION ALL SELECT 1 FROM logical_conversations WHERE quiet_incomplete=1")?.exists([])?;
    if possible && !archive_blocked(root) {
        let barrier = root.join(BARRIER);
        match fs::File::create_new(barrier) {
            Ok(file) => file.sync_all().map_err(|_| MatterStoreError::Unavailable)?,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(_) => return Err(MatterStoreError::Unavailable),
        }
        #[cfg(unix)]
        fs::File::open(root)
            .and_then(|f| f.sync_all())
            .map_err(|_| MatterStoreError::Unavailable)?;
    }
    Ok(())
}

pub(super) fn token(scope: &MemoryScopeKey, id: &str) -> Vec<u8> {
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
        let mut k = self.kernel()?;
        let connection = k.erasure_connection();
        let key = token(scope, id);
        begin_erasure(connection, &key)?;
        finish_erasures(connection)?;
        let (affected_count,covered) = connection.query_row(
            "SELECT affected_count,state='settled' FROM matter_memory_erasures WHERE memory_token=?1",
            [&key], |row| Ok((row.get(0)?,row.get::<_,bool>(1)?)),
        )?;
        Ok(MatterErasureReceipt {
            domain: "matter",
            covered,
            blocked_reason: (!covered).then_some("offline_archive_erasure_required"),
            affected_count,
        })
    }

    pub fn resume_memory_erasure(&self) -> MatterStoreResult<()> {
        if !self
            .path
            .try_exists()
            .map_err(|_| MatterStoreError::Unavailable)?
        {
            return Ok(());
        }
        let mut k = self.kernel()?;
        let connection = k.erasure_connection();
        match check_pending(connection) {
            Ok(()) => return Ok(()),
            Err(MatterStoreError::ErasurePending) => {}
            Err(error) => return Err(error),
        }
        finish_erasures(connection)
    }
}

fn begin_erasure(connection: &mut Connection, key: &[u8]) -> MatterStoreResult<()> {
    protect_copies(connection, Some(key))?;
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    v10::version(&tx).map_err(|_| MatterStoreError::Unavailable)?;
    tx.execute(
        "INSERT OR IGNORE INTO matter_memory_erasures(memory_token,state) VALUES (?1,'pending')",
        [key],
    )?;
    tx.commit()?;
    Ok(())
}

fn finish_erasures(db: &mut Connection) -> MatterStoreResult<()> {
    protect_copies(db, None)?;
    let root = db
        .path()
        .and_then(|p| Path::new(p).parent())
        .ok_or(MatterStoreError::Unavailable)?
        .to_owned();
    loop {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        v10::version(&tx).map_err(|_| MatterStoreError::Unavailable)?;
        let pending = {
            let mut query = tx
                .prepare("SELECT memory_token FROM matter_memory_erasures WHERE state='pending'")?;
            query
                .query_map([], |row| row.get::<_, Vec<u8>>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        if !pending.is_empty() {
            // Only the authorized eraser can replace activity content. SQLite
            // rolls DDL back with the scrub. No concurrent writer sees a gap.
            let trigger: String = tx.query_row(
                "SELECT sql FROM sqlite_schema WHERE type='trigger' AND name='immutable_activity'",
                [],
                |r| r.get(0),
            )?;
            let expected = "CREATE TRIGGER immutable_activity BEFORE UPDATE ON matter_activities\n BEGIN SELECT RAISE(ABORT,'immutable_activity'); END";
            if trigger.replace("\r\n", "\n") != expected {
                return Err(MatterStoreError::Unavailable);
            }
            tx.execute_batch("DROP TRIGGER immutable_activity")?;
            for key in pending {
                scrub(&tx, &key)?;
            }
            tx.execute_batch(&trigger)?;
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
            if archive_blocked(&root) {
                return Ok(());
            }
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
    // Large bodies are intentionally outside the searchable execution ledger.
    // Quarantine the existing set until an offline scrub can attest coverage.
    db.execute("UPDATE foreground_artifacts SET commit_state=CASE WHEN commit_state='pending' THEN 'pending_revoked' ELSE 'revoked' END WHERE commit_state IN ('pending','committed')",[])?;
    // Keep a non-replayable tombstone so a delayed runner cannot reinsert private data.
    db.execute(
        "UPDATE foreground_execution_records SET record_json=NULL,memory_tokens='[]'
        WHERE EXISTS(SELECT 1 FROM json_each(memory_tokens) WHERE value=hex(?1))",
        [key],
    )?;
    let mut query = db.prepare(
        "SELECT DISTINCT matter_id FROM matter_memory_refs WHERE memory_token=?1 AND reference IS NOT NULL",
    )?;
    let ids = query
        .query_map([key], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for id in &ids {
        let raw: String = db.query_row(
            "SELECT json_set(brief_json,'$.status',status,'$.revision',revision,'$.briefRevision',brief_revision,'$.waiting',json(waiting_json),'$.delivery',json(delivery_json)) FROM matters WHERE matter_id=?1",
            [id],
            |r| r.get(0),
        )?;
        let mut doc: Value = decode(&raw)?;
        scrub_document(&mut doc);
        db.execute(
            "UPDATE matter_view_meta SET title=?,revision=revision+1 WHERE matter_id=?",
            params![ERASED, id],
        )?;
        db.execute("UPDATE workspace_writer SET projection_seq=projection_seq+1 WHERE workspace_id=(SELECT scope FROM matters WHERE matter_id=?)",[id])?;
        db.execute(
            "UPDATE matters SET brief_json=?1,revision=revision+1,brief_revision=brief_revision+1,status=?1->>'status',
               waiting_json=json_extract(?1,'$.waiting'),delivery_json=json_extract(?1,'$.delivery'),cancel_json=NULL WHERE matter_id=?2",
            params![encode(&doc)?, id],
        )?;
        db.execute(
            "UPDATE matter_activities SET body=?1,payload_json=json_object(
            'memoryErased',1,'targetRevision',json_extract(payload_json,'$.targetRevision')
        ) WHERE matter_id=?2",
            params![ERASED, id],
        )?;
        db.execute("UPDATE worker_checkpoints SET progress_json=json_remove(progress_json,'$.workerEvents')
            WHERE run_id IN (SELECT run_id FROM matter_runs WHERE matter_id=?)",[id])?;
        db.execute(
            "UPDATE memory_delivery_candidates SET payload_json='{\"memoryErased\":true}',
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
        let store = super::super::tests::live(home.path(), &["test"]);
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
                tx.db.execute("INSERT INTO memory_delivery_candidates VALUES('activity','matter',?,'pending')",[json!({"content":marker}).to_string()])?;
                Ok(())
            })
            .unwrap();
        let mut db = store.kernel().unwrap();
        begin_erasure(db.erasure_connection(), &token(&scope, &reference.id)).unwrap();
        drop(db);
        assert!(matches!(
            store.query("test", MatterQuery::counts()),
            Err(MatterStoreError::ErasurePending)
        ));
        store.resume_memory_erasure().unwrap();
        let receipt = store.erase_memory(&scope, &reference.id).unwrap();
        assert!(receipt.covered);
        assert_eq!(receipt.domain, "matter");
        assert_eq!(receipt.affected_count, 1);
        store
            .require(
                "test",
                MatterQuery::new(move |reader| {
                    assert!(!reader.get("matter")?.to_string().contains(marker));
                    assert!(reader.memory_refs()?.is_empty());
                    assert!(!reader.activities("matter", 0, 10)?[0].body.contains(marker));
                    let payload: String = reader.db.query_row(
                        "SELECT payload_json FROM memory_delivery_candidates WHERE state='unknown'",
                        [],
                        |r| r.get(0),
                    )?;
                    assert!(!payload.contains(marker));
                    Ok(())
                }),
            )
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

    #[test]
    fn unindexed_private_file_blocks_memory_coverage() {
        let home = tempfile::tempdir().unwrap();
        let store = super::super::tests::live(home.path(), &["test"]);
        let root = store.path.parent().unwrap();
        let dir = root.join(format!("private-result-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join(".partial"), b"topic-1").unwrap();
        let scope = MemoryScopeKey::project("test").unwrap();
        assert!(!store.erase_memory(&scope, "topic-1").unwrap().covered);
        assert!(archive_blocked(root));
    }

    #[test]
    fn shared_chain_erasure_does_not_claim_coverage_or_change_history() {
        let home = tempfile::tempdir().unwrap();
        let store = super::super::tests::live(home.path(), &["test"]);
        let root = store.path.parent().unwrap();
        let chain = root.join("test/coordination-v2/segments");
        fs::create_dir_all(&chain).unwrap();
        let file = chain.join("000000000001.jsonl");
        let bytes = br#"{"matterId":"matter","memoryId":"topic-1"}"#;
        fs::write(&file, bytes).unwrap();
        let scope = MemoryScopeKey::project("test").unwrap();
        let reference = MemoryRef {
            scope_key: scope.clone(),
            id: "topic-1".into(),
            revision: MemoryRevision::from_bytes(b"v1"),
        };
        store
            .write("test", |tx| -> MatterStoreResult<()> {
                tx.create("matter", super::super::tests::document("private-marker"))?;
                tx.link_memory("matter", std::slice::from_ref(&reference))
            })
            .unwrap();
        let receipt = store.erase_memory(&scope, &reference.id).unwrap();
        assert!(!receipt.covered);
        assert_eq!(
            receipt.blocked_reason,
            Some("offline_archive_erasure_required")
        );
        assert!(archive_blocked(root));
        assert_eq!(fs::read(file).unwrap(), bytes);
    }

    #[test]
    fn archive_erasure_revokes_read_and_rollback_without_touching_originals() {
        use v10::{
            cutover::{Cutover, EffectAudit},
            legacy_archive::*,
        };
        let home = tempfile::tempdir().unwrap();
        let store = super::super::tests::live(home.path(), &["test"]);
        let root = store.path.parent().unwrap();
        let archive = root.join("legacy_archive");
        fs::create_dir(&archive).unwrap();
        fs::write(archive.join("catalog.json"), "[]").unwrap();
        fs::write(root.join("v9.backup"), b"shared snapshot").unwrap();
        let old = open_read_only(&archive).unwrap();
        let scope = MemoryScopeKey::project("test").unwrap();
        let reference = MemoryRef {
            scope_key: scope.clone(),
            id: "topic-1".into(),
            revision: MemoryRevision::from_bytes(b"v1"),
        };
        store
            .write("test", |tx| -> MatterStoreResult<()> {
                tx.create("matter", super::super::tests::document("private-marker"))?;
                tx.link_memory("matter", std::slice::from_ref(&reference))
            })
            .unwrap();
        for _ in 0..2 {
            let receipt = store.erase_memory(&scope, &reference.id).unwrap();
            assert!(!receipt.covered);
            assert_eq!(
                receipt.blocked_reason,
                Some("offline_archive_erasure_required")
            );
            assert_eq!(receipt.affected_count, 1);
            store.resume_memory_erasure().unwrap();
        }
        assert!(open_read_only(&archive).is_err());
        assert!(
            old.read_legacy_matter_thread(
                &ArchiveScope {
                    workspace_id: "test".into(),
                    bot_id: "bot".into()
                },
                "matter",
                None,
                None,
                1
            )
            .is_err()
        );
        let db = Connection::open(&store.path).unwrap();
        assert!(
            db.prepare("SELECT 1 FROM matter_memory_erasures WHERE state='scrubbed'")
                .unwrap()
                .exists([])
                .unwrap()
        );
        assert!(
            !db.prepare("SELECT 1 FROM matters WHERE instr(brief_json,'private-marker')")
                .unwrap()
                .exists([])
                .unwrap()
        );
        drop(db);
        // ADR 177 keeps a live writer's version guard until shutdown. Prove
        // both refusal while open and erasure fencing after it exits.
        assert!(Cutover::acquire(root).is_err());
        v10::evict_actor(home.path());
        assert!(matches!(
            Cutover::acquire(root)
                .unwrap()
                .rollback(EffectAudit::ProvenEmpty),
            Err(v10::Error::Fenced)
        ));
        assert_eq!(
            fs::read(root.join("v9.backup")).unwrap(),
            b"shared snapshot"
        );
        assert_eq!(fs::read(archive.join("catalog.json")).unwrap(), b"[]");
    }

    #[test]
    fn finish_erasures_accepts_crlf_immutable_activity_trigger_and_preserves_sql() {
        let dir = tempfile::tempdir().unwrap();
        let store = super::super::tests::live(dir.path(), &["test"]);
        let scope = MemoryScopeKey::project("test").unwrap();
        let reference = MemoryRef {
            scope_key: scope.clone(),
            id: "crlf-mem-1".into(),
            revision: MemoryRevision::from_bytes(b"v1"),
        };
        store
            .write("test", |tx| -> MatterStoreResult<()> {
                tx.create("matter", super::super::tests::document("crlf-secret"))?;
                tx.link_memory("matter", std::slice::from_ref(&reference))
            })
            .unwrap();
        let crlf_trigger = "CREATE TRIGGER immutable_activity BEFORE UPDATE ON matter_activities\r\n BEGIN SELECT RAISE(ABORT,'immutable_activity'); END";
        let mut k = store.kernel().unwrap();
        let conn = k.erasure_connection();
        conn.execute_batch("DROP TRIGGER immutable_activity;")
            .unwrap();
        conn.execute_batch(crlf_trigger).unwrap();
        let key = token(&scope, &reference.id);
        begin_erasure(conn, &key).unwrap();
        finish_erasures(conn).unwrap();
        let (affected_count, settled): (i64, bool) = conn
            .query_row(
                "SELECT affected_count, state='settled' FROM matter_memory_erasures WHERE memory_token=?1",
                [&key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert!(settled);
        assert_eq!(affected_count, 1);
        let restored: String = conn
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE type='trigger' AND name='immutable_activity'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(restored, crlf_trigger);
    }
}

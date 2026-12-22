//! ADR 160. Bindings index existing Plan facts. Stop intent, lease revocation
//! and the generation fence share the same IMMEDIATE transaction.
use super::*;
use serde_json::json;

pub const MIGRATION: Option<(u32, &str)> = Some((7, include_str!("worktree_fences.sql")));

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerKey {
    pub session_id: String,
    pub follow_up_epoch: u64,
    pub attempt_id: String,
    pub run_id: String,
    pub generation: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree_id: Option<String>,
}
#[derive(Debug, Clone)]
pub struct Fence {
    pub disposition: String,
    pub fenced: bool,
    pub version: u64,
    pub token: u64,
    pub proof: Option<String>,
}
#[derive(Debug, Clone)]
pub struct Binding {
    pub id: String,
    pub version: u64,
}
pub enum Stop<'a> {
    Request(&'a str),
    Abandon(&'a str),
    Reaped(&'a str),
    Reconciled(&'a str),
}

impl MatterRead<'_> {
    fn require_fences(&self) -> MatterStoreResult<()> {
        if self.version < 7 || self.db.query_row("SELECT count(*) FROM main.sqlite_schema WHERE type='table' AND name IN ('managed_worktrees','worker_fences','worktree_refs')",[],|r| r.get::<_,u32>(0))? != 3 {
            return Err(MatterStoreError::Schema{found:self.version,supported:SCHEMA_VERSION});
        }
        Ok(())
    }
    pub fn pending_worker_sessions(
        &self,
        matter: Option<&str>,
        proved_only: bool,
    ) -> MatterStoreResult<Vec<String>> {
        self.require_fences()?;
        let mut stmt = self.db.prepare(
            "SELECT DISTINCT f.session_id FROM worker_fences f
          LEFT JOIN matter_session_owners o ON o.scope=f.scope AND o.session_id=f.session_id
          WHERE f.scope=?1 AND f.fenced=1 AND (?2 IS NULL OR o.matter_id=?2)
          AND (?3=0 OR f.proof_ref LIKE 'worker-stop:%') ORDER BY f.session_id",
        )?;
        Ok(stmt
            .query_map(params![self.scope, matter, proved_only], |r| r.get(0))?
            .collect::<Result<_, _>>()?)
    }
    pub fn has_unreconciled_fence(&self, id: &str) -> MatterStoreResult<bool> {
        self.require_fences()?;
        Ok(self.db.query_row("SELECT EXISTS(SELECT 1 FROM worker_fences f
            LEFT JOIN matter_session_owners o ON o.scope=f.scope AND o.session_id=f.session_id
            WHERE f.scope=?1 AND f.fenced=1 AND (o.matter_id=?2 OR f.worktree_id=?2 OR f.run_id=?2 OR f.session_id=?2))",
            params![self.scope,id], |r| r.get(0))?)
    }
    /// Physical reuse is forbidden across workspace aliases. Only return a
    /// boolean, never expose another workspace's Plan or worker identity.
    pub fn binding_fenced(&self, key: &str) -> MatterStoreResult<bool> {
        self.require_fences()?;
        Ok(self.db.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM managed_worktrees t JOIN worker_fences f USING(worktree_id)
                WHERE f.fenced=1 AND (
                    t.binding_key=?1
                    OR (length(COALESCE(json_extract(?1,'$.path'),''))>0
                        AND json_extract(t.binding_key,'$.path')=json_extract(?1,'$.path'))
                    OR (length(COALESCE(json_extract(?1,'$.directory'),''))>0
                        AND json_extract(t.binding_key,'$.directory')=json_extract(?1,'$.directory'))
                    OR (length(COALESCE(json_extract(?1,'$.common'),''))>0
                        AND length(COALESCE(json_extract(?1,'$.branch'),''))>0
                        AND json_extract(t.binding_key,'$.common')=json_extract(?1,'$.common')
                        AND json_extract(t.binding_key,'$.branch')=json_extract(?1,'$.branch'))
                )
            )",
            [key],
            |r| r.get(0),
        )?)
    }
    /// A committed dispatch reservation is the start of the durable effect.
    /// Do not release its control ticket if dispatch fails later.
    pub fn worker_dispatch_reserved(&self, op: &str) -> MatterStoreResult<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM matter_idempotency WHERE scope=?1 AND operation_id=?2)",
            params![self.scope, op],
            |r| r.get(0),
        )?)
    }
    pub fn retired_worker(&self, session: &str, epoch: u64) -> MatterStoreResult<bool> {
        self.require_fences()?;
        Ok(self.db.query_row("SELECT EXISTS(SELECT 1 FROM worker_fences WHERE scope=?1 AND session_id=?2 AND follow_up_epoch=?3 AND disposition<>'active')",params![self.scope,session,epoch],|r|r.get(0))?)
    }
    pub fn worker_fence(&self, k: &WorkerKey) -> MatterStoreResult<Option<Fence>> {
        self.require_fences()?;
        let row=self.db.query_row("SELECT disposition,fenced,version,fencing_token,proof_ref,run_id,generation,worktree_id FROM worker_fences
            WHERE scope=?1 AND session_id=?2 AND follow_up_epoch=?3 AND attempt_id=?4",
            params![self.scope,k.session_id,k.follow_up_epoch,k.attempt_id],|r|Ok((Fence{disposition:r.get(0)?,fenced:r.get(1)?,version:r.get(2)?,token:r.get(3)?,proof:r.get(4)?},r.get::<_,String>(5)?,r.get::<_,String>(6)?,r.get::<_,Option<String>>(7)?))).optional()?;
        match row {
            None => Ok(None),
            Some((f, run, generation, tree))
                if run == k.run_id && generation == k.generation && tree == k.worktree_id =>
            {
                Ok(Some(f))
            }
            _ => Err(MatterStoreError::SessionOwned),
        }
    }
    /// Keep the original worktree ID for historical views, even if the
    /// directory no longer exists or its path has been reused.
    pub fn historical_binding(&self, plan: &str) -> MatterStoreResult<Option<Binding>> {
        self.require_fences()?;
        Ok(self.db.query_row("SELECT worktree_id,version FROM managed_worktrees WHERE scope=?1 AND plan_id=?2 ORDER BY rowid DESC LIMIT 1",params![self.scope,plan],|r|Ok(Binding{id:r.get(0)?,version:r.get(1)?})).optional()?)
    }
    pub fn binding(&self, key: &str) -> MatterStoreResult<Option<Binding>> {
        self.require_fences()?;
        Ok(self.db.query_row("SELECT worktree_id,version FROM managed_worktrees WHERE scope=?1 AND binding_key=?2",params![self.scope,key],|r|Ok(Binding{id:r.get(0)?,version:r.get(1)?})).optional()?)
    }
    pub fn worktree_refs(&self, id: &str) -> MatterStoreResult<Vec<Value>> {
        self.require_fences()?;
        let mut stmt=self.db.prepare("SELECT kind,normalized_key,url,created_at FROM worktree_refs JOIN managed_worktrees USING(worktree_id) WHERE scope=?1 AND worktree_id=?2 ORDER BY normalized_key")?;
        let rows=stmt.query_map(params![self.scope,id],|row|{
            Ok(json!({"worktreeId":id,"kind":row.get::<_,String>(0)?,"normalizedKey":row.get::<_,String>(1)?,"url":row.get::<_,String>(2)?,"createdAt":row.get::<_,String>(3)?}))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

impl MatterWrite<'_> {
    pub fn index_worktree(&self, key: &str, plan: &str, id: &str) -> MatterStoreResult<Binding> {
        self.require_fences()?;
        if id.is_empty() || plan.is_empty() || !decode::<Value>(key)?.is_object() {
            return Err(MatterStoreError::Invalid);
        }
        self.db.execute("INSERT INTO managed_worktrees VALUES (?1,?2,?3,?4,1) ON CONFLICT(binding_key) DO NOTHING",params![id,self.scope,key,plan])?;
        self.binding(key)?.ok_or(MatterStoreError::SessionOwned)
    }
    pub fn edit_worktree_ref(
        &self,
        id: &str,
        version: u64,
        key: &str,
        add: Option<(&str, &str)>,
    ) -> MatterStoreResult<Value> {
        self.require_fences()?;
        let current: u64 = self
            .db
            .query_row(
                "SELECT version FROM managed_worktrees WHERE worktree_id=?1 AND scope=?2",
                params![id, self.scope],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(MatterStoreError::NotFound)?;
        if current != version {
            return Err(conflict(current));
        }
        if self.has_unreconciled_fence(id)? {
            return Err(MatterStoreError::SessionOwned);
        }
        let mut record = self
            .worktree_refs(id)?
            .into_iter()
            .find(|v| v["normalizedKey"] == key);
        let changed = if let Some((kind, url)) = add {
            if record.is_none() {
                let at = chrono::Utc::now().to_rfc3339();
                self.db.execute(
                    "INSERT INTO worktree_refs VALUES (?1,?2,?3,?4,?5)",
                    params![id, kind, key, url, at],
                )?;
                record = Some(
                    json!({"worktreeId":id,"kind":kind,"normalizedKey":key,"url":url,"createdAt":at}),
                );
                true
            } else {
                false
            }
        } else {
            self.db.execute(
                "DELETE FROM worktree_refs WHERE worktree_id=?1 AND normalized_key=?2",
                params![id, key],
            )? == 1
        };
        if changed {
            self.db.execute(
                "UPDATE managed_worktrees SET version=version+1 WHERE worktree_id=?1",
                [id],
            )?;
        }
        Ok(
            json!({"worktree":{"worktreeId":id,"version":version+u64::from(changed)},"ref":record,"changed":changed}),
        )
    }
    /// The host may finish draining after the caller's deadline. Attaching
    /// evidence never releases a fence or acknowledges a late tool result.
    pub fn record_reap(&self, k: &WorkerKey, proof: &str) -> MatterStoreResult<()> {
        if !proof.starts_with("worker-stop:") {
            return Err(MatterStoreError::Invalid);
        }
        if let Some(fence) = self.worker_fence(k)?
            && fence.fenced
            && fence.proof.is_none()
        {
            self.db.execute("UPDATE worker_fences SET proof_ref=?5,version=version+(disposition='abandoned') WHERE scope=?1 AND session_id=?2 AND follow_up_epoch=?3 AND attempt_id=?4 AND fenced=1 AND version=?6 AND proof_ref IS NULL",params![self.scope,k.session_id,k.follow_up_epoch,k.attempt_id,proof,fence.version])?;
        }
        Ok(())
    }
    pub fn transition_worker(
        &self,
        k: &WorkerKey,
        expected: u64,
        event: Stop<'_>,
    ) -> MatterStoreResult<Fence> {
        self.require_fences()?;
        if [
            self.scope,
            &k.session_id,
            &k.run_id,
            &k.generation,
            &k.attempt_id,
        ]
        .iter()
        .any(|s| s.trim().is_empty())
        {
            return Err(MatterStoreError::Invalid);
        }
        if let Some(tree) = &k.worktree_id
            && !self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM managed_worktrees WHERE worktree_id=?1 AND scope=?2)",
                params![tree, self.scope],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Err(MatterStoreError::NotFound);
        }
        let old = self.worker_fence(k)?;
        let current = old.as_ref().map_or(1, |f| f.version);
        if current != expected {
            return Err(conflict(current));
        }
        let state = old.as_ref().map_or("active", |f| f.disposition.as_str());
        let (next, fenced, reason, proof) = match (state, event) {
            ("active", Stop::Request(reason)) => ("stopping", true, Some(reason), None),
            ("active" | "stopping", Stop::Abandon(reason)) => {
                ("abandoned", true, Some(reason), None)
            }
            ("stopping", Stop::Reaped(proof)) => ("stopped", false, None, Some(proof)),
            ("abandoned", Stop::Reconciled(proof)) if old.as_ref().is_some_and(|f| f.fenced) => {
                ("abandoned", false, None, Some(proof))
            }
            _ => return Err(conflict(current)),
        };
        if proof.or(reason).is_none_or(|s| s.trim().is_empty()) {
            return Err(MatterStoreError::Invalid);
        }
        let mut token = old.as_ref().map_or(1, |f| f.token);
        if fenced {
            let lease: u64 = self.db.query_row(
                "SELECT COALESCE(MAX(fencing_token),0)
                 FROM matter_run_leases l JOIN matters m USING(matter_id)
                 WHERE m.scope=?1 AND l.run_id IN (?2,?3) AND l.follow_up_epoch=?4",
                params![self.scope, k.session_id, k.run_id, k.follow_up_epoch],
                |r| r.get(0),
            )?;
            token = token
                .max(lease)
                .checked_add(1)
                .ok_or(MatterStoreError::Invalid)?;
        }
        // A later epoch requires a released predecessor. Only a host proof
        // can release the revoked lease, whose original token stays retired.
        self.db.execute(
            "UPDATE matter_run_leases
             SET state=?1, fencing_token=?2, updated_at=?3
             WHERE run_id IN (?4,?5) AND follow_up_epoch=?6
               AND matter_id IN (SELECT matter_id FROM matters WHERE scope=?7)
               AND (fencing_token<?2 OR (state='expired' AND fencing_token=?2))",
            params![
                if fenced { "expired" } else { "released" },
                token,
                chrono::Utc::now().timestamp_millis().to_string(),
                k.session_id,
                k.run_id,
                k.follow_up_epoch,
                self.scope
            ],
        )?;
        self.db.execute(
            "INSERT INTO worker_fences VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,COALESCE(?11,''),?12,?13)
             ON CONFLICT(scope,session_id,follow_up_epoch,attempt_id) DO UPDATE SET
                fencing_token=?8, disposition=?9, fenced=?10, reason=COALESCE(?11,reason),
                proof_ref=COALESCE(?12,proof_ref), version=?13",
            params![self.scope,k.session_id,k.follow_up_epoch,k.attempt_id,k.run_id,
                    k.worktree_id,k.generation,token,next,fenced,reason,proof,current+1],
        )?;
        if let Some(id) = &k.worktree_id {
            self.db.execute(
                "UPDATE managed_worktrees SET version=version+1 WHERE worktree_id=?1",
                [id],
            )?;
        }
        self.worker_fence(k)?.ok_or(MatterStoreError::Unavailable)
    }
}
fn conflict(revision: u64) -> MatterStoreError {
    MatterStoreError::RevisionConflict {
        revision,
        brief_revision: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(db: &Connection) -> MatterWrite<'_> {
        MatterWrite {
            fence: None,
            read: MatterRead {
                db,
                scope: "ws",
                version: check_version(db).unwrap(),
            },
            hook: None,
        }
    }
    #[test]
    fn adr160_schema_missing_or_old_never_means_unfenced() {
        let db = Connection::open_in_memory().unwrap();
        for version in 0..=7 {
            let read = MatterRead {
                db: &db,
                scope: "ws",
                version,
            };
            assert!(matches!(
                read.has_unreconciled_fence("m"),
                Err(MatterStoreError::Schema { .. })
            ));
        }
    }
    #[test]
    fn adr160_binding_fence_requires_nonempty_identity() {
        let dir = tempfile::tempdir().unwrap();
        let db = MatterStore::new(dir.path()).connect(true).unwrap().unwrap();
        let tx = fixture(&db);
        let empty = json!({"path":"","directory":"","common":"","branch":""});
        for (id, key) in [
            ("empty", empty.clone()),
            ("detached", json!({"common":"repo","branch":""})),
            ("unbound", json!({"common":"","branch":"topic"})),
            (
                "bound",
                json!({"path":"/tree","directory":"dev:ino","common":"repo","branch":"topic"}),
            ),
        ] {
            tx.index_worktree(&key.to_string(), id, id).unwrap();
            let worker = WorkerKey {
                session_id: id.into(),
                run_id: id.into(),
                generation: "generation".into(),
                attempt_id: "attempt".into(),
                follow_up_epoch: 0,
                worktree_id: Some(id.into()),
            };
            tx.transition_worker(&worker, 1, Stop::Abandon("unconfirmed"))
                .unwrap();
        }
        for key in [
            json!({"path":""}),
            json!({"directory":""}),
            json!({"path":"/other","common":"","branch":""}),
            json!({"path":"/other","common":"","branch":"topic"}),
            json!({"path":"/other","common":"repo","branch":""}),
            json!({"common":"repo","branch":"other"}),
            json!({"common":"other","branch":"topic"}),
        ] {
            assert!(!tx.binding_fenced(&key.to_string()).unwrap(), "{key}");
        }
        for key in [
            empty, // Exact binding identity remains authoritative.
            json!({"path":"/tree"}),
            json!({"directory":"dev:ino"}),
            json!({"common":"repo","branch":"topic"}),
        ] {
            assert!(tx.binding_fenced(&key.to_string()).unwrap(), "{key}");
        }
    }

    #[test]
    fn adr160_fence_cas_lease_restart_and_ref_scope() {
        let dir = tempfile::tempdir().unwrap();
        let store = MatterStore::new(dir.path());
        let db = store.connect(true).unwrap().unwrap();
        let tx = fixture(&db);
        let key = r#"{"path":"a","directory":"d","common":"c","branch":"topic"}"#;
        let tree = tx.index_worktree(key, "plan", "w").unwrap();
        assert_eq!(tx.index_worktree(key, "plan", "other").unwrap().id, tree.id);
        let reference = Some(("url", "https://example.org"));
        let added = tx.edit_worktree_ref("w", 1, "url:key", reference).unwrap();
        assert_eq!(
            tx.edit_worktree_ref("w", 2, "url:key", reference).unwrap()["ref"],
            added["ref"]
        );
        assert!(tx.edit_worktree_ref("w", 1, "url:key", None).is_err());
        assert!(tx.edit_worktree_ref("w", 2, "url:key", None).is_ok());
        tx.seed_legacy_row("m", super::super::tests::document("matter"))
            .unwrap();
        db.execute("INSERT INTO matter_session_owners VALUES('ws','s','m')", [])
            .unwrap();
        db.execute(
            "INSERT INTO matter_run_leases VALUES('s','m',9,1,60000,'active','1',0)",
            [],
        )
        .unwrap();
        let k = WorkerKey {
            session_id: "s".into(),
            run_id: "r".into(),
            generation: "g".into(),
            follow_up_epoch: 0,
            attempt_id: "a".into(),
            worktree_id: Some("w".into()),
        };
        assert_eq!(
            tx.transition_worker(&k, 1, Stop::Request("cancel"))
                .unwrap()
                .token,
            10
        );
        assert!(tx.transition_worker(&k, 1, Stop::Reaped("proof")).is_err());
        let abandoned = tx
            .transition_worker(&k, 2, Stop::Abandon("uncertain"))
            .unwrap();
        assert!(abandoned.fenced);
        assert_eq!(abandoned.token, 11);
        drop(db);
        let db = store.connect(true).unwrap().unwrap();
        let tx = fixture(&db);
        for id in ["m", "s", "r", "w"] {
            assert!(tx.has_unreconciled_fence(id).unwrap());
        }
        assert!(
            tx.binding_fenced(r#"{"path":"a","branch":"other"}"#)
                .unwrap()
        );
        assert!(store.heartbeat_run_lease("ws", "s", 9, 2).is_err());
        assert!(store.acquire_run_lease("ws", "m", "s", 3).is_err());
        let mut other = fixture(&db);
        other.read.scope = "other";
        assert!(!other.has_unreconciled_fence("m").unwrap());
        assert!(other.edit_worktree_ref("w", 5, "key", reference).is_err());
        assert!(tx.transition_worker(&k, 3, Stop::Reaped("late")).is_err());
        let mut stale = k.clone();
        stale.generation = "stale".into();
        assert!(tx.record_reap(&stale, "worker-stop:old").is_err());
        tx.record_reap(&k, "worker-stop:late").unwrap();
        let pending = tx.worker_fence(&k).unwrap().unwrap();
        assert!(pending.fenced);
        assert_eq!(pending.proof.as_deref(), Some("worker-stop:late"));
        assert_eq!(pending.version, 4);
        let closed = tx
            .transition_worker(&k, 4, Stop::Reconciled("worker-stop:late"))
            .unwrap();
        assert!(!closed.fenced);
        assert_eq!(closed.disposition, "abandoned");
        assert_eq!(closed.token, 11);
        assert_eq!(
            db.query_row(
                "SELECT state FROM matter_run_leases WHERE run_id='s'",
                [],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            "released"
        );
        assert!(store.heartbeat_run_lease("ws", "s", 9, 4).is_err());
        assert!(tx.retired_worker("s", 0).unwrap());
        assert!(!tx.retired_worker("s", 1).unwrap());
        assert!(store.acquire_run_lease("ws", "m", "s", 4).is_err());
        let next = WorkerKey {
            follow_up_epoch: 1,
            attempt_id: "b".into(),
            run_id: "r2".into(),
            generation: "g2".into(),
            ..k
        };
        tx.transition_worker(&next, 1, Stop::Request("stop"))
            .unwrap();
        assert!(tx.transition_worker(&next, 2, Stop::Reaped("")).is_err());
        let stopped = tx
            .transition_worker(&next, 2, Stop::Reaped("worker-stop:exit"))
            .unwrap();
        assert!(!stopped.fenced);
        assert_eq!(stopped.disposition, "stopped");
        assert_eq!(stopped.proof.as_deref(), Some("worker-stop:exit"));
    }
    // Build genuine pre-v7 prefixes, then let the production store migrate them.
    #[test]
    fn adr160_existing_prefixes_readonly_rollback_and_fence_catalog() {
        for source in 0..=6_i64 {
            let root = tempfile::tempdir().unwrap();
            let store = MatterStore::new(root.path());
            fs::create_dir_all(store.path.parent().unwrap()).unwrap();
            let db = Connection::open(&store.path).unwrap();
            let mut doc = super::super::tests::document("kept");
            doc["claim"] = json!({"outcome":"unknown","executionEpoch":73});
            if source > 0 {
                db.execute_batch(include_str!("schema.sql")).unwrap();
                db.execute("INSERT INTO matters(matter_id,scope,number,document) VALUES ('kept','ws',1,?1)",[doc.to_string()]).unwrap();
            }
            if source >= 2 {
                db.execute_batch(include_str!("dossier.sql")).unwrap()
            }
            if source >= 3 {
                db.execute_batch(include_str!("collaboration_bus.sql"))
                    .unwrap()
            }
            if source >= 4 {
                db.execute_batch("ALTER TABLE matter_run_leases ADD COLUMN follow_up_epoch INTEGER NOT NULL DEFAULT 0;
                INSERT INTO matter_run_leases VALUES ('old','kept',9,1,60000,'expired','then',77);").unwrap()
            }
            for &(version, sql) in MIGRATIONS.iter().flatten() {
                if i64::from(version) <= source {
                    db.execute_batch(sql).unwrap()
                }
            }
            db.pragma_update(None, "user_version", source).unwrap();
            drop(db);
            store
                .offline_read("ws", |r| {
                    if let Some(read) = r {
                        assert_eq!(read.version, source);
                        assert!(matches!(
                            read.has_unreconciled_fence("kept"),
                            Err(MatterStoreError::Schema { .. })
                        ));
                        assert!(!read.db.table_exists(None, "worker_fences")?);
                    }
                    Ok::<_, MatterStoreError>(())
                })
                .unwrap();
            if source >= 4 {
                let mut db = Connection::open(&store.path).unwrap();
                {
                    let tx = db.transaction().unwrap();
                    tx.execute_batch(include_str!("worktree_fences.sql"))
                        .unwrap();
                    // Dropping the transaction before the migration commit
                    // must not leave catalog fragments or lose older rows.
                }
                assert_eq!(check_version(&db).unwrap(), source);
                assert!(!db.table_exists(None, "managed_worktrees").unwrap());
            }
            std::thread::scope(|scope| {
                for _ in 0..3 {
                    scope.spawn(||store.offline_write("ws",|tx|{
                        assert_eq!(tx.version,SCHEMA_VERSION);
                        if source>0 {assert_eq!(fingerprint(&tx.get("kept")?)?,fingerprint(&doc)?);}
                        if source>=4 {assert_eq!(tx.db.query_row("SELECT follow_up_epoch FROM matter_run_leases WHERE run_id='old'",[],|r|r.get::<_,i64>(0))?,77);}
                        Ok::<_,MatterStoreError>(())
                    }).unwrap());
                }
            });
            let db = store.connect(true).unwrap().unwrap();
            assert_eq!(check_version(&db).unwrap(), SCHEMA_VERSION);
            assert_eq!(db.query_row("SELECT count(*) FROM pragma_table_list WHERE name IN ('worker_fences','managed_worktrees','worktree_refs') AND strict=1",[],|r|r.get::<_,u32>(0)).unwrap(),3);
            assert_eq!(db.query_row("SELECT count(*) FROM sqlite_schema WHERE type='index' AND name IN ('worker_fences_tree','worker_fences_run')",[],|r|r.get::<_,u32>(0)).unwrap(),2);
            assert!(db.execute("INSERT INTO worktree_refs VALUES ('missing','pr','p','https://example.org','now')",[]).is_err());
            assert_eq!(db.query_row("SELECT count(*) FROM sqlite_schema WHERE type='trigger' AND name='fenced_run_lease'",[],|r|r.get::<_,u32>(0)).unwrap(),1);
            assert!(!fixture(&db).has_unreconciled_fence("kept").unwrap());
            db.execute_batch("DROP TABLE worktree_refs").unwrap();
            assert!(matches!(
                fixture(&db).has_unreconciled_fence("kept"),
                Err(MatterStoreError::Schema { .. })
            ));
        }
    }
}

/// Workspace-local recovery index. Never infer a checkout from a Matter alone:
/// two attempts of the same Matter can own different directories.
#[derive(Clone, Debug, PartialEq)]
pub struct ProtectedCheckout {
    pub key: WorkerKey,
    pub version: u64,
    pub plan: String,
    pub binding: Value,
    pub matter: Option<String>,
    pub number: Option<u64>,
    pub title: Option<String>,
    pub status: Option<String>,
    pub active: bool,
    pub stopping: bool,
    pub missing_index: bool,
    pub fenced: bool,
    pub proof: Option<String>,
}

impl MatterRead<'_> {
    pub(crate) fn effective_fence_run_id(&self, k: &WorkerKey) -> MatterStoreResult<String> {
        if self
            .db
            .prepare("SELECT 1 FROM matter_runs WHERE scope=?1 AND run_id=?2")?
            .exists(params![self.scope, k.run_id])?
        {
            return Ok(k.run_id.clone());
        }
        let legacy: Option<String> = self
            .db
            .query_row(
                "SELECT l.new_id FROM legacy_map l
                 JOIN matter_runs r ON r.scope=l.workspace_id AND r.run_id=l.new_id
                 WHERE l.workspace_id=?1 AND l.kind='run' AND l.old_key=json_array(?2,?3)
                   AND r.session_id=?2 AND r.epoch=?3",
                params![self.scope, k.session_id, k.follow_up_epoch],
                |r| r.get(0),
            )
            .optional()?;
        Ok(legacy.unwrap_or_else(|| k.run_id.clone()))
    }

    pub fn protected_checkouts(&self) -> MatterStoreResult<Vec<ProtectedCheckout>> {
        self.require_fences()?;
        let mut q=self.db.prepare(
        "SELECT f.session_id,f.follow_up_epoch,f.attempt_id,f.run_id,f.generation,f.worktree_id,
         f.version,coalesce(t.plan_id,x.resource_json->>'planId',''),t.binding_key,o.matter_id,m.number,coalesce(v.title,json_extract(m.brief_json,'$.title')),m.status,
         (f.disposition NOT IN ('abandoned','stopping') OR
          (m.active_run_id IS NOT NULL AND coalesce(ar.state,'')!='settled' AND m.active_run_id NOT IN (f.run_id,coalesce(r.run_id,f.run_id))) OR
          EXISTS(SELECT 1 FROM frozen_review_pairs WHERE primary_run IN (f.run_id,coalesce(r.run_id,f.run_id))) OR
          EXISTS(SELECT 1 FROM matter_runs r2 WHERE r2.scope=f.scope
             AND (r2.session_id=f.session_id OR (r2.matter_id=o.matter_id AND (m.status!='delivered' OR (m.active_run_id IS NOT NULL AND coalesce(ar.state,'')!='settled'))))
             AND r2.state IN ('reserved','running','waiting','stopping')
             AND (r2.run_id NOT IN (f.run_id,coalesce(r.run_id,f.run_id)) OR r2.epoch!=f.follow_up_epoch OR r2.session_id!=f.session_id)) OR
          EXISTS(SELECT 1 FROM matter_run_leases l WHERE (l.matter_id=o.matter_id OR l.run_id IN (f.run_id,f.session_id,coalesce(r.run_id,f.run_id)))
             AND l.state='active' AND l.heartbeat_at_ms+l.ttl_ms>?2
             AND (l.run_id NOT IN (f.run_id,f.session_id,coalesce(r.run_id,f.run_id)) OR l.follow_up_epoch!=f.follow_up_epoch
                OR l.fencing_token>=f.fencing_token OR f.disposition!='abandoned'))),
          f.fenced,f.proof_ref,f.disposition='stopping',t.worktree_id IS NULL,x.resource_json->>'$.deliveryBinding.worktreePath'
         FROM worker_fences f LEFT JOIN managed_worktrees t ON f.worktree_id=t.worktree_id AND f.scope=t.scope
         LEFT JOIN legacy_map lm ON lm.workspace_id=f.scope AND lm.kind='run' AND lm.old_key=json_array(f.session_id,f.follow_up_epoch)
         LEFT JOIN matter_runs r ON r.scope=f.scope AND r.session_id=f.session_id AND r.epoch=f.follow_up_epoch
           AND r.run_id=CASE WHEN EXISTS(SELECT 1 FROM matter_runs r0 WHERE r0.scope=f.scope AND r0.run_id=f.run_id) THEN f.run_id ELSE coalesce(lm.new_id,f.run_id) END
         LEFT JOIN run_resources x ON x.run_id=r.run_id
         LEFT JOIN matter_session_owners o ON f.scope=o.scope AND f.session_id=o.session_id
         LEFT JOIN matters m ON m.scope=f.scope AND m.matter_id=o.matter_id
         LEFT JOIN matter_runs ar ON ar.scope=f.scope AND ar.run_id=m.active_run_id
         LEFT JOIN matter_view_meta v ON m.matter_id=v.matter_id
         WHERE f.scope=?1 AND (f.worktree_id IS NOT NULL OR x.resource_json->>'$.deliveryBinding.worktreePath' IS NOT NULL) AND (f.fenced OR f.proof_ref GLOB 'owner_manual_attestation:*:no_live_process' OR f.proof_ref GLOB 'owner_manual_attestation:*:record_only')
         ORDER BY f.fenced DESC,t.rowid DESC,f.rowid DESC")?;
        Ok(q.query_map(
            params![self.scope, chrono::Utc::now().timestamp_millis()],
            |r| {
                Ok(ProtectedCheckout {
                    key: WorkerKey {
                        session_id: r.get(0)?,
                        follow_up_epoch: r.get(1)?,
                        attempt_id: r.get(2)?,
                        run_id: r.get(3)?,
                        generation: r.get(4)?,
                        worktree_id: r.get(5)?,
                    },
                    version: r.get(6)?,
                    plan: r.get(7)?,
                    binding: match r.get::<_, Option<String>>(8)? {
                        Some(key) => {
                            serde_json::from_str(&key).map_err(|_| rusqlite::Error::InvalidQuery)?
                        }
                        None => json!({"path":r.get::<_,Option<String>>(18)?}),
                    },
                    stopping: r.get(16)?,
                    missing_index: r.get(17)?,
                    matter: r.get(9)?,
                    number: r.get(10)?,
                    title: r.get(11)?,
                    status: r.get(12)?,
                    active: r.get(13)?,
                    fenced: r.get(14)?,
                    proof: r.get(15)?,
                })
            },
        )?
        .collect::<rusqlite::Result<_>>()?)
    }
}

// The confirmation is scoped to a single historical execution. Never clear a
// different run's pointer or reinterpret an independent unknown as success.
impl MatterWrite<'_> {
    pub fn restore_owner_index(&self, r: &ProtectedCheckout) -> MatterStoreResult<()> {
        let id = r
            .key
            .worktree_id
            .as_deref()
            .ok_or(MatterStoreError::Invalid)?;
        if self.index_worktree(&r.binding.to_string(), &r.plan, id)?.id != id {
            return Err(MatterStoreError::SessionOwned);
        }
        self.db.execute("UPDATE worker_fences SET worktree_id=?1 WHERE scope=?2 AND session_id=?3 AND follow_up_epoch=?4 AND attempt_id=?5 AND worktree_id IS NULL AND version=?6 AND fenced=1",
            params![id,self.scope,r.key.session_id,r.key.follow_up_epoch,r.key.attempt_id,r.version])?;
        Ok(())
    }

    pub fn settle_owner_cancellation(
        &self,
        id: &str,
        k: &WorkerKey,
        audit: &str,
    ) -> MatterStoreResult<()> {
        let f = self.worker_fence(k)?.ok_or(MatterStoreError::NotFound)?;
        if f.fenced
            || f.disposition != "abandoned"
            || f.proof.as_deref() != Some(audit)
            || !audit.starts_with("owner_manual_attestation:")
        {
            return Err(MatterStoreError::OperationConflict);
        }
        let run = self.effective_fence_run_id(k)?;
        let now = chrono::Utc::now();
        let ms = now.timestamp_millis();
        let closing=self.db.prepare("SELECT 1 FROM matters m JOIN matter_runs r USING(matter_id,scope)
            WHERE m.scope=?1 AND m.matter_id=?2 AND r.run_id=?3 AND r.session_id=?4 AND r.epoch=?5
              AND m.status!='delivered' AND (m.active_run_id IS NULL OR m.active_run_id=r.run_id)
              AND (m.cancel_json->>'settling'=1 OR m.brief_json->>'cancelSettling'=1
                  OR (r.state='effect_unknown' AND (m.active_run_id=r.run_id OR m.status!='cancelled')))
              AND NOT EXISTS(SELECT 1 FROM frozen_review_pairs WHERE primary_run=r.run_id)")?
            .exists(params![self.scope,id,&run,k.session_id,k.follow_up_epoch])?;
        self.apply_worker_fence(id, k)?;
        if !closing || self.has_unreconciled_fence(id)? {
            return Ok(());
        }
        // Preserve the historical unknown as a fact in the cancellation receipt.
        // Settled here closes the scheduling slot, never the effect itself.
        if self.db.prepare("SELECT 1 FROM matter_runs WHERE scope=? AND matter_id=? AND run_id!=? AND state!='settled'")?
            .exists(params![self.scope,id,&run])? {return Ok(())}
        let unknown=self.db.execute("UPDATE matter_runs SET state='settled',ended_at=coalesce(ended_at,?1),version=version+1 WHERE scope=?2 AND matter_id=?3 AND run_id=?4 AND state='effect_unknown'",params![ms,self.scope,id,&run])?;
        let stamp = now.to_rfc3339();
        self.db.execute("UPDATE matters SET active_run_id=NULL,status='cancelled',waiting_json=NULL,revision=revision+1,changed_at=?1,
          cancel_json=json_set(coalesce(cancel_json,'{}'),'$.settling',json('false'),'$.ownerAuditRef',?2,'$.previousUnknown',?3),
          brief_json=json_set(json_remove(brief_json,'$.waitingOn'),'$.revision',revision+1,'$.status','cancelled','$.cancelSettling',json('false'),
          '$.activeRunId',NULL,'$.cancelledRunId',?4,'$.needsYou',json('false'),'$.needsYouDecision',NULL,'$.otherHumanGate',json('false'),
          '$.waiting',NULL,'$.updatedAt',?5,'$.lastEffectiveChangeAt',?5,'$.ownerAuditRef',?2,'$.previousUnknown',?3)
          WHERE scope=?6 AND matter_id=?7 AND (active_run_id IS NULL OR active_run_id=?4)",
          params![ms,audit,unknown,&run,stamp,self.scope,id])?;
        Ok(())
    }
}

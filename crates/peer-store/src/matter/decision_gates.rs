//! The gate and the orphan clock share the Matter writer's IMMEDIATE transaction.
use super::*;
pub const MIGRATION: Option<(u32, &str)> = Some((8, include_str!("decision_gates.sql")));

#[derive(Debug, PartialEq)]
pub struct Epoch {
    pub number: u64,
    pub activity: i64,
    pub due: i64,
    pub fired: Option<u64>,
    pub paused: bool,
}

impl MatterRead<'_> {
    fn gate_schema(&self) -> MatterStoreResult<()> {
        let installed = self.db.query_row(
            "SELECT count(*) FROM main.sqlite_schema
             WHERE type='table' AND name IN ('decision_gates','matter_orphan_epochs')",
            [],
            |r| r.get::<_, i64>(0),
        )?;
        if self.version < 8 || installed != 2 {
            return Err(MatterStoreError::Schema {
                found: self.version,
                supported: SCHEMA_VERSION,
            });
        }
        Ok(())
    }

    pub fn cited_gate_reply(
        &self,
        id: &str,
        gate: &str,
        activity: &str,
    ) -> MatterStoreResult<Option<String>> {
        Ok(self
            .db
            .query_row(
                "SELECT a.body FROM matter_activities a JOIN matters m USING(matter_id)
            WHERE m.scope=?1 AND a.matter_id=?2 AND a.activity_id=?3 AND a.actor_kind='user'
            AND a.payload_json->>'$.gateId'=?4 AND json_type(a.payload_json,'$.ownerInputId')='text'
            AND a.payload_json->>'$.logicalConversationId'=m.logical_conversation_id",
                params![self.scope, id, activity, gate],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn open_gate(&self, id: &str) -> MatterStoreResult<Option<Value>> {
        self.gate(id, None)
    }

    pub fn gate(&self, id: &str, gate: Option<&str>) -> MatterStoreResult<Option<Value>> {
        self.gate_schema()?;
        let row: Option<String> = self
            .db
            .query_row(
                "SELECT json_object('workspaceId',scope,'matterId',matter_id,'gateId',gate_id,
          'expectedMatterVersion',expected_matter_version,'version',version,'status',status,
          'contextMd',context_md,'questions',json(questions_json),'answers',json(answers_json),
          'createdByRunId',created_by_run_id,'createdAt',created_at,'updatedAt',updated_at,
          'answeredAt',CASE WHEN status<>'open' THEN updated_at ELSE NULL END,
          'sourceTurnId',NULLIF(created_by_run_id,''))
          FROM decision_gates WHERE scope=?1 AND matter_id=?2 AND
          ((?3 IS NULL AND status='open') OR gate_id=?3)",
                params![self.scope, id, gate],
                |r| r.get(0),
            )
            .optional()?;
        row.map(|r| decode(&r)).transpose()
    }

    pub fn latest_gate_id(&self, id: &str) -> MatterStoreResult<Option<String>> {
        self.gate_schema()?;
        Ok(self.db.query_row(
            "SELECT gate_id FROM decision_gates WHERE scope=?1 AND matter_id=?2 ORDER BY rowid DESC LIMIT 1",
            params![self.scope,id],|r|r.get(0),
        ).optional()?)
    }

    pub fn orphan_epoch(&self, id: &str) -> MatterStoreResult<Option<Epoch>> {
        self.gate_schema()?;
        Ok(self
            .db
            .query_row(
                "SELECT epoch,activity_at_ms,due_at_ms,fired_revision,state='paused'
             FROM matter_orphan_epochs WHERE scope=?1 AND matter_id=?2 AND state<>'closed'",
                params![self.scope, id],
                |r| {
                    Ok(Epoch {
                        number: r.get(0)?,
                        activity: r.get(1)?,
                        due: r.get(2)?,
                        fired: r.get(3)?,
                        paused: r.get(4)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn orphan_run_block(&self, id: &str) -> MatterStoreResult<Option<String>> {
        Ok(self.db.query_row("SELECT CASE WHEN state IN ('effect_unknown','stopping') THEN 'unknown_stop' ELSE 'active_run' END AS reason
          FROM run_documents WHERE scope=?1 AND matter_id=?2 AND state!='settled'
          ORDER BY reason DESC LIMIT 1",params![self.scope,id],|r|r.get(0)).optional()?)
    }
    pub fn has_pending_task_mail(&self, id: &str) -> MatterStoreResult<bool> {
        Ok(self
            .db
            .prepare(
                "SELECT 1 FROM worker_mailbox b JOIN matter_documents m USING(matter_id)
         WHERE m.scope=? AND m.matter_id=? AND b.state IN ('pending','leased','unknown')",
            )?
            .exists(params![self.scope, id])?)
    }
}

pub struct GateDraft<'a> {
    pub gate: &'a str,
    pub expected: u64,
    pub context: &'a str,
    pub questions: &'a Value,
    pub run: Option<&'a str>,
    pub at: &'a str,
}
impl MatterWrite<'_> {
    pub fn create_gate(&self, id: &str, draft: GateDraft<'_>) -> MatterStoreResult<()> {
        let GateDraft {
            gate,
            expected,
            context,
            questions,
            run,
            at,
        } = draft;
        self.gate_schema()?;
        self.db.execute("INSERT INTO decision_gates (scope,matter_id,gate_id,expected_matter_version,context_md,questions_json,status,created_by_run_id,created_at,updated_at,version)
          VALUES (?1,?2,?3,?4,?5,?6,'open',?7,?8,?8,1)",params![self.scope,id,gate,expected,context,encode(questions)?,run,at])?;
        Ok(())
    }

    pub fn finish_gate(
        &self,
        id: &str,
        gate: &str,
        status: &str,
        answers: Option<&Value>,
        at: &str,
    ) -> MatterStoreResult<()> {
        if !matches!(status,"cancelled"|"superseded") || self.db.execute("UPDATE decision_gates SET status=?4,answers_json=?5,updated_at=?6,version=version+1
          WHERE scope=?1 AND matter_id=?2 AND gate_id=?3 AND status='open'",params![self.scope,id,gate,status,answers.map(encode).transpose()?,at])?!=1 {
           return Err(MatterStoreError::Invalid);
        }
        Ok(())
    }

    pub fn sync_gate_revision(&self, id: &str, revision: u64, at: &str) -> MatterStoreResult<()> {
        self.db.execute(
            "UPDATE decision_gates SET expected_matter_version=?3,updated_at=?4,version=version+1
        WHERE scope=?1 AND matter_id=?2 AND status='open' AND expected_matter_version<?3",
            params![self.scope, id, revision, at],
        )?;
        Ok(())
    }

    pub fn schedule_orphan(&self, id: &str, activity: i64, due: i64) -> MatterStoreResult<()> {
        self.db.execute("INSERT INTO matter_orphan_epochs(scope,matter_id,epoch,activity_at_ms,due_at_ms,state)
          SELECT ?1,?2,COALESCE(MAX(epoch),0)+1,?3,?4,'pending' FROM matter_orphan_epochs WHERE scope=?1 AND matter_id=?2
          ON CONFLICT(scope,matter_id) WHERE state<>'closed' DO UPDATE SET activity_at_ms=?3,due_at_ms=?4
          WHERE state='pending' AND activity_at_ms<?3",params![self.scope,id,activity,due])?;
        Ok(())
    }

    pub fn pause_orphan(&self, id: &str, paused: bool) -> MatterStoreResult<()> {
        let (from, to) = if paused {
            ("pending", "paused")
        } else {
            ("paused", "pending")
        };
        self.db.execute(
            "UPDATE matter_orphan_epochs SET state=?4 WHERE scope=?1 AND matter_id=?2 AND state=?3",
            params![self.scope, id, from, to],
        )?;
        Ok(())
    }

    pub fn close_orphan(&self, id: &str) -> MatterStoreResult<()> {
        self.db.execute("UPDATE matter_orphan_epochs SET state='closed' WHERE scope=?1 AND matter_id=?2 AND state<>'closed'",params![self.scope,id])?;
        Ok(())
    }

    pub fn fire_orphan(
        &self,
        id: &str,
        epoch: u64,
        revision: u64,
        now: i64,
    ) -> MatterStoreResult<bool> {
        Ok(self.db.execute(
            "UPDATE matter_orphan_epochs SET state='fired',fired_revision=?4
        WHERE scope=?1 AND matter_id=?2 AND epoch=?3 AND state='pending' AND due_at_ms<=?5
        AND EXISTS(SELECT 1 FROM matters WHERE scope=?1 AND matter_id=?2 AND revision=?4)",
            params![self.scope, id, epoch, revision, now],
        )? == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::document;
    use super::*;
    use serde_json::json;

    #[test]
    fn adr160_gate_schema_indexes_and_epoch_cas() -> MatterStoreResult<()> {
        let db = Connection::open_in_memory()?;
        db.pragma_update(None, "foreign_keys", true)?;
        db.execute_batch(include_str!("schema.sql"))?;
        let read = |scope, version| MatterRead {
            db: &db,
            scope,
            version,
        };
        assert!(matches!(
            read("ws", 8).open_gate("m"),
            Err(MatterStoreError::Schema { .. })
        ));
        db.execute_batch(include_str!("decision_gates.sql"))?;
        assert!(matches!(
            read("ws", 7).open_gate("m"),
            Err(MatterStoreError::Schema { .. })
        ));
        let tx = MatterWrite {
            fence: None,
            read: read("ws", 8),
            hook: None,
        };
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM pragma_table_list WHERE name IN ('decision_gates','matter_orphan_epochs') AND strict=1",
                [],
                |row| row.get::<_, i64>(0),
            )?,
            2
        );
        assert!(tx.schedule_orphan("missing", 0, 45_000).is_err());
        tx.seed_legacy_row("m", document("test"))?;
        let q = json!([{"questionId":"q"}]);
        let create = |id| {
            tx.create_gate(
                "m",
                GateDraft {
                    gate: id,
                    expected: 1,
                    context: "",
                    questions: &q,
                    run: None,
                    at: "t",
                },
            )
        };
        assert!(db.execute("INSERT INTO decision_gates VALUES ('g','other','m',1,'','[{}]','open',NULL,NULL,'t','t',1)", []).is_err());
        create("g")?;
        assert!(create("other").is_err());
        assert_eq!(tx.open_gate("m")?.unwrap()["gateId"], "g");
        assert!(read("other", 8).open_gate("m")?.is_none());
        tx.finish_gate("m", "g", "cancelled", None, "t")?;
        assert!(
            tx.finish_gate("m", "g", "answered", Some(&json!([])), "t")
                .is_err()
        );
        create("other")?;
        tx.schedule_orphan("m", 0, 45_000)?;
        assert!(!tx.fire_orphan("m", 1, 1, 44_999)?);
        assert!(!tx.fire_orphan("m", 1, 2, 45_000)?);
        assert!(tx.fire_orphan("m", 1, 1, 45_000)?);
        assert!(!tx.fire_orphan("m", 1, 1, 45_000)?);
        tx.close_orphan("m")?;
        tx.schedule_orphan("m", 45_000, 90_000)?;
        assert!(tx.fire_orphan("m", 2, 1, 90_000).is_err());
        assert_eq!(tx.orphan_epoch("m")?.unwrap().number, 2);
        Ok(())
    }

    #[test]
    fn adr160_gate_upgrade_v0_to_v7() -> MatterStoreResult<()> {
        assert_eq!(SCHEMA_VERSION, 9);
        for version in 0..8 {
            let home = tempfile::tempdir().unwrap();
            let store = MatterStore::new(home.path());
            fs::create_dir_all(store.path.parent().unwrap()).unwrap();
            let db = Connection::open(&store.path)?;
            if version >= 1 {
                db.execute_batch(include_str!("schema.sql"))?;
                let tx = MatterWrite {
                    fence: None,
                    read: MatterRead {
                        db: &db,
                        scope: "ws",
                        version,
                    },
                    hook: None,
                };
                tx.seed_legacy_row("m", document("preserved"))?;
            }
            if version >= 2 {
                db.execute_batch(include_str!("dossier.sql"))?;
            }
            if version >= 3 {
                db.execute_batch(include_str!("collaboration_bus.sql"))?;
            }
            if version >= 4 {
                db.execute_batch("ALTER TABLE matter_run_leases ADD COLUMN follow_up_epoch INTEGER NOT NULL DEFAULT 0;")?;
            }
            for &(n, sql) in MIGRATIONS.iter().flatten() {
                if i64::from(n) <= version {
                    db.execute_batch(sql)?;
                }
            }
            db.pragma_update(None, "user_version", version)?;
            drop(db);
            if version > 0 {
                store.offline_read("ws", |r| {
                    let r = r.unwrap();
                    assert_eq!(r.version, version);
                    assert!(matches!(
                        r.open_gate("m"),
                        Err(MatterStoreError::Schema { .. })
                    ));
                    assert_eq!(check_version(r.db)?, version);
                    Ok::<_, MatterStoreError>(())
                })?;
            }
            if version == 7 {
                let db = Connection::open(&store.path)?;
                db.execute_batch("CREATE TABLE matter_orphan_epochs (id INTEGER PRIMARY KEY);")?;
                assert!(
                    store
                        .offline_write("ws", |_| Ok::<_, MatterStoreError>(()))
                        .is_err()
                );
                assert_eq!(check_version(&db)?, 7);
                assert_eq!(
                    db.query_row(
                        "SELECT count(*) FROM sqlite_schema WHERE name='decision_gates'",
                        [],
                        |r| r.get::<_, i64>(0)
                    )?,
                    0
                );
                db.execute_batch("DROP TABLE matter_orphan_epochs;")?;
            }
            std::thread::scope(|scope| {
                for _ in 0..3 {
                    scope.spawn(|| {
                        store
                            .offline_write("ws", |tx| {
                                assert_eq!(tx.version, SCHEMA_VERSION);
                                if version > 0 {
                                    assert_eq!(tx.get("m")?["title"], "preserved");
                                }
                                assert!(tx.open_gate("m")?.is_none());
                                assert!(tx.orphan_epoch("m")?.is_none());
                                Ok::<_, MatterStoreError>(())
                            })
                            .unwrap()
                    });
                }
            });
        }
        Ok(())
    }
}
